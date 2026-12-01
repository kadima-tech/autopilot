import assert from "node:assert/strict";
import test from "node:test";
import {
  createVaultKey,
  decryptHarnessCredential,
  encryptHarnessCredential,
  sealedBoxPublicKey,
  sealVaultKeyForRecipient,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import {
  billChatTurn,
  billedToApiCredits,
  brokerUsageProfiles,
  exchangeRefreshToken,
  getBrokerSettings,
  issueBrokerCapability,
  mintBrokerToken,
  mintUsageToken,
  recordBillingEvidence,
  resolveBilling,
  revokeBrokerAccount,
  saveBrokerAccount,
  saveBrokerVaultKey,
} from "./credential-broker";
import { rotateVault } from "./harness-credentials";
import { listAccounts } from "./accounts";

interface Fixture {
  db: Db;
  env: NodeJS.ProcessEnv;
  vaultKey: string;
  accountId: string;
  leaseId: string;
  brokerToken: string;
}

async function fixture(t: test.TestContext, options: { adapter?: "codex" | "grok" } = {}): Promise<Fixture> {
  const db = await openMemoryDb();
  t.after(() => db.close());
  const adapter = options.adapter ?? "codex";
  const vaultKey = await createVaultKey();
  const secret = await createVaultKey();
  const publicKey = await sealedBoxPublicKey(secret);
  const env = { AUTOPILOT_BROKER_SECRET_KEY: secret };

  const recoveryWrap = {
    v: 1,
    alg: "hkdf-sha256+xchacha20poly1305-ietf",
    salt: Buffer.alloc(16).toString("base64url"),
    nonce: Buffer.alloc(24).toString("base64url"),
    ciphertext: Buffer.from("wrap").toString("base64url"),
  };
  await db.exec(`
    insert into credential_vaults (id, recovery_wrap) values ('vault_install', '${JSON.stringify(recoveryWrap)}'::jsonb);
    insert into projects (id, name, slug) values ('p1','One','one');
    insert into repos (id, project_id, name, mirror_path) values ('repo_1','p1','web','/tmp/none');
    insert into project_tasks (id, project_id, title, status, sort_order) values ('task_1','p1','Ship broker','in_progress',0);
    insert into workstreams (id, project_id, project_task_id, repo_id, title, objective, status, branch, base_branch)
      values ('ws_1','p1','task_1','repo_1','Ship broker','Ship broker','running','agent/broker','main');
    insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
      values ('work_1','ws_1','Ship broker','Ship broker','low','running',false);
    insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, branch)
      values ('run_1','work_1','ws_1',1,'running','${adapter}','${adapter}/default','agent/broker');
    insert into runtimes (id, name, host, os, arch, token, status, public_key, fingerprint, approval_state)
      values ('rt_1','Worker','host','darwin','arm64','token','online','x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8','rtfp-0000-0000-0000-0000-0000','approved');
  `);

  const envelope = await sealVaultKeyForRecipient(vaultKey, publicKey);
  await saveBrokerVaultKey(db, { envelope });
  const ciphertext = await encryptHarnessCredential(vaultKey, "refresh-token-1");
  const saved = await saveBrokerAccount(db, {
    harnessId: adapter,
    displayName: "Personal",
    accountId: "acct_1",
    planType: "plus",
    ciphertext,
  });
  assert.equal(saved.ok, true);
  if (!saved.ok) throw new Error("account was not saved");

  const leaseId = "lease_1";
  await db.rows(
    `insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token, status)
     values ($1,'run_1','rt_1',1,now() + interval '1 hour','tool','active')`,
    [leaseId],
  );
  const billing = {
    mode: "subscription" as const,
    label: "Subscription usage (unverified)",
    source: "profile" as const,
    accountId: saved.account.id,
  };
  const account = await db.one<Record<string, any>>(`select * from broker_accounts where id = $1`, [saved.account.id]);
  const capability = await issueBrokerCapability(db, { leaseId, billing, account });
  assert.ok(capability);
  return {
    db,
    env,
    vaultKey,
    accountId: saved.account.id,
    leaseId,
    brokerToken: capability!.token,
  };
}

function fetchReturning(body: unknown, init: { status?: number } = {}) {
  const calls: Array<{ url: string; body: string }> = [];
  const fetchImpl = (async (url: string | URL | Request, options?: RequestInit) => {
    calls.push({ url: String(url), body: String(options?.body ?? "") });
    return new Response(JSON.stringify(body), {
      status: init.status ?? 200,
      headers: { "content-type": "application/json" },
    });
  }) as unknown as typeof fetch;
  return { fetchImpl, calls };
}

test("a mint refreshes once, persists the rotated refresh token and never returns it", async (t) => {
  const f = await fixture(t);
  const { fetchImpl, calls } = fetchReturning({
    access_token: "access-token-1",
    refresh_token: "refresh-token-2",
    expires_in: 3600,
    id_token: `x.${Buffer.from(
      JSON.stringify({ "https://api.openai.com/auth": { chatgpt_account_id: "acct_1", chatgpt_plan_type: "plus" } }),
    ).toString("base64url")}.y`,
  });

  const minted = await mintBrokerToken(f.db, f.brokerToken, { env: f.env, fetchImpl });
  assert.equal(minted.ok, true);
  if (!minted.ok) return;
  assert.equal(minted.token.accessToken, "access-token-1");
  assert.equal(minted.token.accountId, "acct_1");
  assert.equal(minted.token.planType, "plus");
  assert.equal(minted.token.billing, "subscription");
  assert.equal(minted.token.billingLabel, "Subscription usage (unverified)");
  assert.equal(JSON.stringify(minted.token).includes("refresh-token"), false);

  // The rotated refresh token reached the encrypted column, not a log.
  const row = await f.db.one<Record<string, any>>(`select * from broker_accounts where id = $1`, [f.accountId]);
  assert.equal(await decryptHarnessCredential(f.vaultKey, row!.ciphertext), "refresh-token-2");
  const attempt = await f.db.one<Record<string, any>>(
    `select * from broker_refresh_attempts where account_id = $1 order by started_at desc limit 1`,
    [f.accountId],
  );
  assert.equal(attempt?.outcome, "rotated");

  // The next mint is cached: no second vendor call spends the single-use token.
  const again = await mintBrokerToken(f.db, f.brokerToken, { env: f.env, fetchImpl });
  assert.equal(again.ok, true);
  assert.equal(calls.length, 1);

  // A harness refresh callback says the token it holds was rejected, so the
  // broker must spend the lineage again instead of returning the cache.
  const forced = await mintBrokerToken(f.db, f.brokerToken, { env: f.env, fetchImpl, forceRefresh: true });
  assert.equal(forced.ok, true);
  assert.equal(calls.length, 2);

  const audit = await f.db.one<Record<string, any>>(
    `select * from settings_audit where action = 'broker.mint' order by created_at desc limit 1`,
  );
  assert.equal(audit?.subject_id, f.accountId);
  const detail = typeof audit?.detail === "string" ? JSON.parse(audit.detail) : audit?.detail;
  assert.equal(detail.runId, "run_1");
  assert.equal(detail.runtimeId, "rt_1");
  assert.equal(JSON.stringify(detail).includes("access-token"), false);
});

test("two waiters share one vendor refresh", async (t) => {
  const f = await fixture(t);
  let release!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  let calls = 0;
  const fetchImpl = (async () => {
    calls += 1;
    await gate;
    return new Response(
      JSON.stringify({ access_token: "shared", refresh_token: "refresh-2", expires_in: 3600 }),
      { status: 200, headers: { "content-type": "application/json" } },
    );
  }) as unknown as typeof fetch;

  const first = mintBrokerToken(f.db, f.brokerToken, { env: f.env, fetchImpl });
  const second = mintBrokerToken(f.db, f.brokerToken, { env: f.env, fetchImpl });
  await new Promise((resolve) => setTimeout(resolve, 50));
  release();
  const [a, b] = await Promise.all([first, second]);
  assert.equal(a.ok, true);
  assert.equal(b.ok, true);
  if (a.ok && b.ok) assert.equal(a.token.accessToken, b.token.accessToken);
  assert.equal(calls, 1);
});

test("a refused refresh marks needs_reconnect once and does not retry", async (t) => {
  const f = await fixture(t);
  const { fetchImpl, calls } = fetchReturning({ code: "refresh_token_reused" }, { status: 400 });
  const first = await mintBrokerToken(f.db, f.brokerToken, { env: f.env, fetchImpl });
  assert.equal(first.ok, false);
  if (!first.ok) assert.match(first.error, /already used/);
  const row = await f.db.one<Record<string, any>>(`select * from broker_accounts where id = $1`, [f.accountId]);
  assert.equal(row?.status, "needs_reconnect");
  assert.equal(row?.status_reason, "refresh_token_reused");

  const second = await mintBrokerToken(f.db, f.brokerToken, { env: f.env, fetchImpl });
  assert.equal(second.ok, false);
  assert.equal(calls.length, 1, "a needs_reconnect account is not tried again");
});

test("a crash between rotation and persist becomes a controlled reconnect", async (t) => {
  const f = await fixture(t);
  await f.db.rows(
    `insert into broker_refresh_attempts (id, account_id, owner_id, generation_before, outcome)
     values ('crashed', $1, 'dead-process', 1, 'in_flight')`,
    [f.accountId],
  );
  const { fetchImpl, calls } = fetchReturning({ access_token: "never", expires_in: 3600 });
  const result = await mintBrokerToken(f.db, f.brokerToken, { env: f.env, fetchImpl });
  assert.equal(result.ok, false);
  if (!result.ok) assert.match(result.error, /could not be saved/);
  assert.equal(calls.length, 0, "the old refresh token is never replayed");
  const row = await f.db.one<Record<string, any>>(`select * from broker_accounts where id = $1`, [f.accountId]);
  assert.equal(row?.status, "needs_reconnect");
  assert.equal(row?.status_reason, "crash_during_refresh");
});

test("a revoked runtime or account cannot mint", async (t) => {
  const f = await fixture(t);
  await f.db.rows(`update runtimes set approval_state = 'removed' where id = 'rt_1'`);
  const denied = await mintBrokerToken(f.db, f.brokerToken, {
    env: f.env,
    fetchImpl: fetchReturning({ access_token: "no" }).fetchImpl,
  });
  assert.equal(denied.ok, false);
  if (!denied.ok) assert.equal(denied.code, "capability_invalid");

  await f.db.rows(`update runtimes set approval_state = 'approved' where id = 'rt_1'`);
  const revoked = await revokeBrokerAccount(f.db, f.accountId);
  assert.equal(revoked.ok, true);
  const row = await f.db.one<Record<string, any>>(`select * from broker_accounts where id = $1`, [f.accountId]);
  assert.equal(row?.ciphertext, null);
  const deniedAgain = await mintBrokerToken(f.db, f.brokerToken, { env: f.env });
  assert.equal(deniedAgain.ok, false);
  if (!deniedAgain.ok) assert.equal(deniedAgain.code, "account_revoked");
});

test("billing defaults to credits and a subscription failure never falls back", async (t) => {
  const f = await fixture(t);
  const credits = await resolveBilling(f.db, { adapter: "codex" });
  assert.equal(credits.ok, true);
  if (credits.ok) {
    assert.equal(credits.billing.mode, "credits");
    assert.equal(credits.billing.label, "API credits");
  }

  const subscription = await resolveBilling(f.db, {
    adapter: "codex",
    profileSettings: { billingMode: "subscription" },
  });
  assert.equal(subscription.ok, true);
  if (subscription.ok) {
    assert.equal(subscription.billing.mode, "subscription");
    assert.equal(subscription.billing.source, "profile");
    assert.equal(subscription.billing.label, "Subscription usage (unverified)");
  }

  await f.db.rows(`update broker_accounts set status = 'needs_reconnect', status_reason = 'refresh_token_reused'`);
  const refused = await resolveBilling(f.db, {
    adapter: "codex",
    profileSettings: { billingMode: "subscription" },
  });
  assert.equal(refused.ok, false);
  if (!refused.ok) {
    assert.equal(refused.code, "account_needs_reconnect");
    assert.match(refused.error, /will not retry or switch to API credits/);
  }

  // A project on subscription still runs its other harnesses on their own sign-in.
  const claudeInProject = await resolveBilling(f.db, {
    adapter: "claude",
    projectConfiguration: { billingMode: "subscription" },
  });
  assert.equal(claudeInProject.ok, true);
  if (claudeInProject.ok) {
    assert.equal(claudeInProject.billing.mode, "credits", "no broker capability, no key stripped");
    assert.equal(claudeInProject.billing.label, "Harness sign-in");
    assert.equal(claudeInProject.account, null);
  }
  // A profile that explicitly asks the broker for a harness it does not serve is refused.
  const unsupported = await resolveBilling(f.db, {
    adapter: "claude",
    profileSettings: { billingMode: "subscription" },
  });
  assert.equal(unsupported.ok, false);
});

test("billing evidence stays unproven until an operator records it", async (t) => {
  const f = await fixture(t);
  const settings = await getBrokerSettings(f.db, f.env);
  assert.equal(settings.available, true);
  assert.equal(settings.vaultKeySealed, true);
  assert.equal(settings.harnesses.find((h) => h.harnessId === "codex")?.billingLabel, "Subscription usage (unverified)");
  const recorded = await recordBillingEvidence(f.db, f.accountId);
  assert.equal(recorded.ok, true);
  if (recorded.ok) assert.equal(recorded.account.billingLabel, "Subscription usage");
});

test("vault rotation must cover the broker or it refuses the write", async (t) => {
  const f = await fixture(t);
  const recoveryWrap = {
    v: 1,
    alg: "hkdf-sha256+xchacha20poly1305-ietf",
    salt: Buffer.alloc(16).toString("base64url"),
    nonce: Buffer.alloc(24).toString("base64url"),
    ciphertext: Buffer.from("new-wrap").toString("base64url"),
  };
  const refused = await rotateVault(f.db, { recoveryWrap, recipients: [], credentials: [] });
  assert.equal(refused.ok, false);
  if (!refused.ok) assert.match(refused.error, /subscription account/);

  const reencrypted = await encryptHarnessCredential(f.vaultKey, "refresh-token-rotated");
  const rotated = await rotateVault(f.db, {
    recoveryWrap,
    recipients: [],
    credentials: [],
    brokerAccounts: [{ id: f.accountId, ciphertext: reencrypted }],
  });
  assert.equal(rotated.ok, true);
  const sealed = await f.db.one(`select * from broker_vault_keys where id = 'broker_install'`);
  assert.equal(sealed, null, "the old sealed vault key is not reused after a rotation");
  const row = await f.db.one<Record<string, any>>(`select * from broker_accounts where id = $1`, [f.accountId]);
  assert.equal(Number(row?.generation), 2);
});

test("the refresh exchange is one form-encoded OAuth grant", async () => {
  let seen: { url: string; body: string; contentType: string | null } | null = null;
  const fetchImpl = (async (url: string | URL | Request, options?: RequestInit) => {
    seen = {
      url: String(url),
      body: String(options?.body ?? ""),
      contentType: new Headers(options?.headers).get("content-type"),
    };
    return new Response(JSON.stringify({ access_token: "at", expires_in: 60 }), { status: 200 });
  }) as unknown as typeof fetch;
  const result = await exchangeRefreshToken({
    tokenEndpoint: "https://auth.example/token",
    clientId: "client",
    scope: "openid offline_access",
    refreshToken: "rt-secret",
    fetchImpl,
  });
  assert.equal(result.accessToken, "at");
  assert.equal(seen!.url, "https://auth.example/token");
  assert.match(seen!.contentType ?? "", /application\/x-www-form-urlencoded/);
  const form = new URLSearchParams(seen!.body);
  assert.equal(form.get("grant_type"), "refresh_token");
  assert.equal(form.get("refresh_token"), "rt-secret");
  assert.equal(form.get("client_id"), "client");
});

test("a design or planning turn on subscription gets a capability the broker honours; credits gets none", async (t) => {
  const f = await fixture(t);
  await f.db.exec(`
    insert into design_reviews (id, project_id, title, brief, mode) values ('dreview_1','p1','Design','Brief','annotated-spec');
    insert into chat_turns (id, surface, chat_id, review_id, status, adapter, runtime_id, lease_id, epoch, expires_at)
      values ('designrun_1','design','dreview_1','dreview_1','running','codex','rt_1','designlease_1',1, now() + interval '10 minutes');
  `);

  const credits = await billChatTurn(f.db, { turnId: "designrun_1", leaseId: "designlease_1", adapter: "codex" });
  assert.equal(credits.ok, true);
  if (!credits.ok) return;
  assert.equal(credits.billing.mode, "credits");
  assert.equal(credits.broker, null, "a credits turn carries no mint capability");

  const billed = await billChatTurn(f.db, {
    turnId: "designrun_1",
    leaseId: "designlease_1",
    adapter: "codex",
    projectConfiguration: { billingMode: "subscription" },
  });
  assert.equal(billed.ok, true);
  if (!billed.ok || !billed.broker) throw new Error("expected a capability");
  assert.equal(billed.billing.mode, "subscription");
  assert.equal(billed.billing.accountId, f.accountId);

  const { fetchImpl } = fetchReturning({ access_token: "access-turn", refresh_token: "refresh-token-2", expires_in: 3600 });
  const minted = await mintBrokerToken(f.db, billed.broker.token, { env: f.env, fetchImpl });
  assert.equal(minted.ok, true, minted.ok ? "" : minted.error);
  if (minted.ok) assert.equal(minted.token.accessToken, "access-turn");

  // A finished turn's capability stops working, like a released lease.
  await f.db.rows(`update chat_turns set status = 'completed' where id = 'designrun_1'`);
  const after = await mintBrokerToken(f.db, billed.broker.token, { env: f.env, fetchImpl });
  assert.equal(after.ok, false);

  // A subscription turn with no healthy account fails with the reconnect reason, never credits.
  await revokeBrokerAccount(f.db, f.accountId);
  const refused = await billChatTurn(f.db, {
    turnId: "designrun_1",
    leaseId: "designlease_1",
    adapter: "codex",
    projectConfiguration: { billingMode: "subscription" },
  });
  assert.equal(refused.ok, false);
});

test("a node turn (Review) on subscription gets a capability the broker honours", async (t) => {
  const f = await fixture(t);
  await f.db.exec(`
    insert into node_turns (id, project_id, agent, status, adapter, runtime_id, lease_id, epoch, lease_expires_at, title)
      values ('nturn_1','p1','review','running','codex','rt_1','nlease_1',1, now() + interval '60 seconds','Review');
  `);
  const billed = await billChatTurn(f.db, {
    turnId: "nturn_1",
    turnTable: "node_turns",
    leaseId: "nlease_1",
    adapter: "codex",
    projectConfiguration: { billingMode: "subscription" },
  });
  if (!billed.ok || !billed.broker) throw new Error("expected a capability");
  const { fetchImpl } = fetchReturning({ access_token: "access-node", refresh_token: "refresh-token-3", expires_in: 3600 });
  const minted = await mintBrokerToken(f.db, billed.broker.token, { env: f.env, fetchImpl });
  assert.equal(minted.ok, true, minted.ok ? "" : minted.error);
  await f.db.rows(`update node_turns set status = 'completed' where id = 'nturn_1'`);
  const after = await mintBrokerToken(f.db, billed.broker.token, { env: f.env, fetchImpl });
  assert.equal(after.ok, false);
});

test("a harness on its own sign-in is labelled as that, and as API credits only when that is known", async (t) => {
  const f = await fixture(t);
  await f.db.exec(`
    insert into harness_profiles (id, harness_id, name) values
      ('prof_ambient','claude','Ambient'), ('prof_oauth','claude','Token'), ('prof_claude_key','claude','Key');
  `);
  const sealed = JSON.stringify(await encryptHarnessCredential(f.vaultKey, "secret"));
  await f.db.rows(
    `insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
       ('cred_oauth','prof_oauth','claude','claude_code_oauth_token','vault_install', $1::jsonb),
       ('cred_claude_key','prof_claude_key','claude','openai_api_key','vault_install', $1::jsonb)`,
    [sealed],
  );
  const cases: Array<[string, Parameters<typeof resolveBilling>[1], string, string]> = [
    ["no profile", { adapter: "claude" }, "Harness sign-in", "default"],
    ["no stored credential", { adapter: "claude", profileId: "prof_ambient" }, "Harness sign-in", "default"],
    ["a subscription token", { adapter: "claude", profileId: "prof_oauth" }, "Harness sign-in", "default"],
    ["an API key", { adapter: "claude", profileId: "prof_claude_key" }, "API credits", "profile"],
    ["profile says credits", { adapter: "claude", profileId: "prof_oauth", profileSettings: { billingMode: "credits" } }, "API credits", "profile"],
    ["project says credits", { adapter: "claude", profileId: "prof_oauth", projectConfiguration: { billingMode: "credits" } }, "API credits", "project"],
    ["project says subscription", { adapter: "claude", profileId: "prof_oauth", projectConfiguration: { billingMode: "subscription" } }, "Harness sign-in", "project"],
    ["an API-key-only harness, nothing stored", { adapter: "opencode" }, "Harness sign-in", "default"],
    ["a broker harness by default", { adapter: "codex" }, "API credits", "default"],
    ["another broker harness by default", { adapter: "grok" }, "API credits", "default"],
  ];
  for (const [name, input, label, source] of cases) {
    const resolved = await resolveBilling(f.db, input);
    assert.equal(resolved.ok, true, name);
    if (!resolved.ok) continue;
    assert.equal(resolved.billing.mode, "credits", name);
    assert.equal(resolved.billing.label, label, name);
    assert.equal(resolved.billing.source, source, name);
    assert.equal(resolved.account, null, name);
    assert.equal(billedToApiCredits({ billing_mode: resolved.billing.mode, billing_label: resolved.billing.label }), label === "API credits", name);
  }
});

test("each account bills itself: a run uses its profile's subscription, an API-key account pays credits", async (t) => {
  const f = await fixture(t);
  await f.db.exec(`
    insert into harness_profiles (id, harness_id, name) values
      ('prof_personal','codex','Personal'), ('prof_work','codex','Work'), ('prof_key','codex','API key');
  `);
  const second = await saveBrokerAccount(f.db, {
    harnessId: "codex",
    displayName: "Work",
    accountId: "acct_2",
    profileId: "prof_work",
    ciphertext: await encryptHarnessCredential(f.vaultKey, "refresh-token-work"),
  });
  assert.equal(second.ok, true, second.ok ? "" : second.error);
  await f.db.rows(`update broker_accounts set profile_id = 'prof_personal' where account_id = 'acct_1'`);
  await f.db.rows(
    `insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext)
     values ('cred_key','prof_key','codex','openai_api_key','vault_install', $1::jsonb)`,
    [JSON.stringify(await encryptHarnessCredential(f.vaultKey, "sk-test"))],
  );

  // The project says credits, but a subscription account bills the subscription.
  const work = await resolveBilling(f.db, { adapter: "codex", profileId: "prof_work", projectConfiguration: { billingMode: "credits" } });
  assert.equal(work.ok, true);
  if (work.ok) {
    assert.equal(work.billing.mode, "subscription");
    assert.equal(work.account?.account_id, "acct_2", "the run's own account, not the oldest");
  }
  const personal = await resolveBilling(f.db, { adapter: "codex", profileId: "prof_personal" });
  assert.equal(personal.ok && personal.account?.account_id, "acct_1");

  // The project says subscription, but an API-key account pays credits.
  const key = await resolveBilling(f.db, { adapter: "codex", profileId: "prof_key", projectConfiguration: { billingMode: "subscription" } });
  assert.equal(key.ok && key.billing.mode, "credits");

  const accounts = await listAccounts(f.db);
  const byProfile = new Map(accounts.map((account) => [account.profileId, account]));
  assert.equal(byProfile.get("prof_work")?.kind, "broker");
  assert.equal(byProfile.get("prof_work")?.billing, "subscription");
  assert.equal(byProfile.get("prof_work")?.methodId, "chatgpt-subscription");
  assert.equal(byProfile.get("prof_key")?.billing, "credits");
  assert.equal(byProfile.get("prof_key")?.methodLabel, "OpenAI API key");
  assert.equal(accounts.filter((account) => account.harnessId === "codex" && account.kind === "broker").length, 2);
});

test("a subscription connected before accounts were profiles is still listed and still used", async (t) => {
  const f = await fixture(t);
  const accounts = await listAccounts(f.db);
  const legacy = accounts.find((account) => account.brokerAccountId === f.accountId);
  assert.equal(legacy?.profileId, null);
  assert.equal(legacy?.status, "ready");
  const billed = await resolveBilling(f.db, { adapter: "codex", profileSettings: { billingMode: "subscription" } });
  assert.equal(billed.ok && billed.account?.id, f.accountId);
});

test("an approved runtime gets a token to read a configured account's allowance, without a lease", async (t) => {
  const f = await fixture(t);
  await f.db.rows(`update broker_accounts set profile_id = 'prof_sub' where id = $1`, [f.accountId]);
  assert.deepEqual(await brokerUsageProfiles(f.db), [{ profileId: "prof_sub", harnessId: "codex" }]);

  const { fetchImpl, calls } = fetchReturning({ access_token: "access-usage", refresh_token: "refresh-token-2", expires_in: 3600 });
  const minted = await mintUsageToken(f.db, "rt_1", "prof_sub", { env: f.env, fetchImpl });
  assert.equal(minted.ok, true);
  if (!minted.ok) return;
  assert.equal(minted.token.accessToken, "access-usage");
  assert.equal(calls.length, 1);

  // A second read uses the cached token and leaves no audit entry of its own.
  const audits = async () =>
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from settings_audit where action = 'broker.mint'`))?.n ?? 0);
  const before = await audits();
  const cached = await mintUsageToken(f.db, "rt_1", "prof_sub", { env: f.env, fetchImpl });
  assert.equal(cached.ok && cached.token.accessToken, "access-usage");
  assert.equal(calls.length, 1);
  assert.equal(await audits(), before);

  const unknown = await mintUsageToken(f.db, "rt_1", "prof_other", { env: f.env, fetchImpl });
  assert.equal(unknown.ok, false);
  assert.equal(!unknown.ok && unknown.code, "account_missing");

  await f.db.rows(`update runtimes set approval_state = 'pending' where id = 'rt_1'`);
  const pending = await mintUsageToken(f.db, "rt_1", "prof_sub", { env: f.env, fetchImpl });
  assert.equal(pending.ok, false);
  assert.equal(!pending.ok && pending.code, "capability_invalid");

  await revokeBrokerAccount(f.db, f.accountId);
  assert.deepEqual(await brokerUsageProfiles(f.db), []);
});
