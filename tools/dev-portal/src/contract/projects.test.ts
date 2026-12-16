import assert from "node:assert/strict";
import test from "node:test";
import { createServer, type Server } from "node:http";
import { contract } from "./harness";

/** Its own authorization server (spec metadata, dynamic registration, token endpoint), so sign-in and callback run for real. */
async function oauthMcpServer(): Promise<{ url: string; close(): Promise<void> }> {
  const server: Server = createServer((req, res) => {
    const path = (req.url ?? "").split("?")[0];
    const base = `http://127.0.0.1:${(server.address() as { port: number }).port}`;
    const json = (status: number, body: unknown) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(body));
    };
    req.resume();
    if (path === "/mcp") {
      res.writeHead(401, { "www-authenticate": `Bearer resource_metadata="${base}/.well-known/oauth-protected-resource/mcp"` });
      return res.end();
    }
    if (path === "/.well-known/oauth-protected-resource/mcp") return json(200, { resource: `${base}/mcp`, authorization_servers: [base] });
    if (path === "/.well-known/oauth-authorization-server") {
      return json(200, {
        issuer: base,
        authorization_endpoint: `${base}/authorize`,
        token_endpoint: `${base}/token`,
        registration_endpoint: `${base}/register`,
        code_challenge_methods_supported: ["S256"],
      });
    }
    if (path === "/register") return json(201, { client_id: "contract_client" });
    if (path === "/token") return json(200, { access_token: "contract_token", refresh_token: "contract_refresh", expires_in: 3600 });
    return json(404, {});
  });
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  return {
    url: `http://127.0.0.1:${(server.address() as { port: number }).port}/mcp`,
    close: () => new Promise((done) => server.close(() => done())),
  };
}

test("project routes answer as documented", async (t) => {
  const api = await contract(t, ["projects"]);
  const project = { id: "proj_notes" };
  const unknown = { id: "proj_missing" };

  assert.equal((await api.call("get", "/api/projects")).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}", { params: project })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}", { params: unknown })).status, 404);
  assert.equal((await api.call("get", "/api/projects/{id}/ci", { params: project })).status, 200);
  assert.deepEqual((await api.call("get", "/api/projects/{id}/ci", { params: unknown })).body, { repositories: [] });
  assert.equal((await api.call("get", "/api/projects/{id}/environments", { params: project })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}/environments", { params: unknown })).status, 404);
  assert.equal((await api.call("get", "/api/projects/{id}/vault", { params: project })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}/mcps", { params: project })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}/mcps", { params: unknown })).status, 404);
  // Services: a project without a compose file lists none; the file is the configuration.
  const services = await api.call("get", "/api/projects/{id}/services", { params: project });
  assert.equal(services.status, 200);
  assert.deepEqual(services.body.services, []);
  assert.equal((await api.call("get", "/api/projects/{id}/services", { params: unknown })).status, 404);
  assert.equal((await api.call("get", "/api/projects/{id}/vault", { params: unknown })).status, 404);
  assert.equal((await api.call("get", "/api/projects/{id}/stategraphs", { params: project, query: { workstreamId: "ws_missing" } })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}/stategraphs", { params: unknown })).status, 404);
  assert.equal((await api.call("get", "/api/projects/{id}/stategraphs/{run}", { params: { ...project, run: "nturn_missing" } })).status, 404);

  const workflow = await api.call("get", "/api/projects/{id}/workflow", { params: project });
  assert.equal(workflow.body.source, "default");
  assert.equal((await api.call("get", "/api/projects/{id}/workflow", { params: unknown })).status, 404);
  const saved = await api.call("put", "/api/projects/{id}/workflow", { params: project, body: { workflow: workflow.body.workflow } });
  assert.equal(saved.status, 200);
  assert.equal(saved.body.source, "saved");
  assert.equal((await api.call("put", "/api/projects/{id}/workflow", { params: project, body: { workflow: { version: 1 } } })).body.issues.length > 0, true);
  assert.equal((await api.call("put", "/api/projects/{id}/workflow", { params: project, body: {} })).status, 400);
  assert.equal((await api.call("put", "/api/projects/{id}/workflow", { params: unknown, body: { workflow: workflow.body.workflow } })).status, 404);

  // Integrations: a Linear connection without a key syncs with an error, not a failure.
  assert.equal((await api.call("get", "/api/projects/{id}/integrations", { params: unknown })).status, 404);
  const sync = "/api/projects/{id}/integrations/{integrationId}/sync";
  assert.equal((await api.call("post", sync, { params: { ...project, integrationId: "int_missing" } })).status, 400);
  const linear = await api.command("project.integration.save", { projectId: project.id, provider: "linear", name: "Linear", config: {} });
  const integrationId: string = linear.body.result.integration.id;
  assert.equal((await api.call("get", "/api/projects/{id}/integrations", { params: project })).body.integrations.length, 1);
  const synced = await api.call("post", sync, { params: { ...project, integrationId } });
  assert.equal(synced.status, 200);
  assert.equal(synced.body.result.errors.length, 1);

  // GitHub: without an OAuth app or a credential, each route refuses.
  assert.equal((await api.call("get", "/api/integrations/github/oauth/status")).body.available, false);
  assert.equal((await api.call("get", "/api/projects/{id}/integrations/github/repositories", { params: project, query: { query: "notes" } })).status, 400);
  assert.equal((await api.call("post", "/api/projects/{id}/integrations/github/oauth/start", { params: project, body: {} })).status, 400);
  assert.equal((await api.call("post", "/api/projects/{id}/integrations/github/oauth/start", { params: unknown, body: {} })).status, 400);
  assert.equal((await api.call("post", "/api/projects/{id}/integrations/github/oauth/{flowId}/poll", { params: { ...project, flowId: "ghflow_missing" } })).status, 400);

  const created = await api.command("projectTask.create", { projectId: project.id, title: "Pin notes", objective: "Let a note be pinned." });
  const taskId: string = created.body.result.task.id;
  assert.equal((await api.call("get", "/api/project-tasks")).body.tasks.length, 1);
  assert.equal((await api.call("get", "/api/project-tasks", { query: { projectId: unknown.id, projectIds: `${project.id},proj_other` } })).body.tasks.length, 1);
  assert.equal((await api.call("get", "/api/project-tasks/{id}", { params: { id: taskId } })).body.task.objective, "Let a note be pinned.");
  assert.equal((await api.call("get", "/api/project-tasks/{id}", { params: { id: "ptask_missing" } })).status, 404);

  const note = await api.command("projectNote.create", { projectId: project.id, title: "Pinning", body: "Pin notes to the top." });
  const noteId: string = note.body.result.note.id;
  const notes = "/api/projects/{projectId}/notes";
  assert.equal((await api.call("get", notes, { params: { projectId: project.id }, query: { q: "Pin", status: "raw", includeArchived: "1", includeDismissed: "true" } })).body.notes.length, 1);
  assert.equal((await api.call("get", notes, { params: { projectId: project.id }, query: { status: "bogus" } })).status, 400);
  assert.equal((await api.call("get", notes, { params: { projectId: unknown.id } })).status, 404);
  const one = "/api/projects/{projectId}/notes/{noteId}";
  assert.equal((await api.call("get", one, { params: { projectId: project.id, noteId } })).body.note.body, "Pin notes to the top.");
  assert.equal((await api.call("get", one, { params: { projectId: project.id, noteId: "pnote_missing" } })).status, 404);
  assert.equal((await api.call("get", one, { params: { projectId: unknown.id, noteId } })).status, 404);

  // The capture tray: the only project, so the capture is filed there.
  const capture = await api.command("note.capture", { body: "Captured idea" });
  const captureId: string = capture.body.result.capture.id;
  assert.equal((await api.call("get", "/api/note-captures")).body.captures.length, 1);
  assert.equal((await api.call("get", "/api/note-captures/{id}", { params: { id: captureId } })).status, 200);
  assert.equal((await api.call("get", "/api/note-captures/{id}", { params: { id: "ncap_missing" } })).status, 404);

  // Conductor: none on this machine.
  assert.equal((await api.call("get", "/api/import/conductor")).body.available, false);

  // An OAuth MCP server: sign in through the callback, which a used or missing state cannot repeat.
  const oauth = await oauthMcpServer();
  t.after(() => oauth.close());
  const oauthMcp = await api.run("project.mcp.save", { projectId: project.id, name: "OAuth MCP", transport: "http", url: oauth.url, auth: "oauth", access: [] });
  const started = await api.run("project.mcp.oauth.start", { projectId: project.id, mcpId: oauthMcp.mcp.id, apiUrl: api.api.base });
  const state = new URL(started.authorizationUrl).searchParams.get("state")!;
  assert.equal((await api.call("get", "/api/mcp-oauth/callback", { query: { state, code: "contract_code" } })).status, 200);
  const signedIn = (await api.call("get", "/api/projects/{id}/mcps", { params: project })).body.servers.find((s: { id: string }) => s.id === oauthMcp.mcp.id);
  assert.equal(signedIn.status, "configured");
  assert.ok(!JSON.stringify(signedIn).includes("contract_token"));
  assert.equal((await api.call("get", "/api/mcp-oauth/callback", { query: { state, code: "contract_code" } })).status, 400);
  assert.equal((await api.call("get", "/api/mcp-oauth/callback")).status, 400);
  await api.run("project.mcp.oauth.disconnect", { projectId: project.id, mcpId: oauthMcp.mcp.id });

  api.done();
});
