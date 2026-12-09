//! The app-server bridge against a fake `codex app-server` (needs `node`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autopilot_contracts::credential_broker::{BillingMode, BrokerMintedToken};
use autopilot_worker_harness_codex::app_server::{run_codex_app_server, AppServerEvent, AppServerOptions, Mint};
use autopilot_worker_kit::broker::MintResult;
use tokio_util::sync::CancellationToken;

fn fake() -> Option<PathBuf> {
    let has_node = std::process::Command::new("node").arg("--version").output().is_ok_and(|out| out.status.success());
    has_node.then(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake-codex-app-server.mjs"))
}

fn token(access: String) -> BrokerMintedToken {
    BrokerMintedToken {
        access_token: access,
        expires_at: "2099-01-01T00:00:00.000Z".into(),
        account_id: "acct_fake".into(),
        plan_type: Some("plus".into()),
        harness_id: "codex".into(),
        billing: BillingMode::Subscription,
        billing_label: "Subscription usage (unverified)".into(),
    }
}

fn options(binary: PathBuf, calls: Arc<AtomicUsize>, forced: Arc<AtomicUsize>, fail_on: Option<usize>) -> AppServerOptions {
    let home = std::env::temp_dir();
    let mint: Mint = Arc::new(move |force| {
        let count = calls.fetch_add(1, Ordering::SeqCst) + 1;
        if force {
            forced.fetch_add(1, Ordering::SeqCst);
        }
        Box::pin(async move {
            if fail_on.is_some_and(|n| count >= n) {
                MintResult::Failed { error: "the subscription account needs a reconnect".into(), code: None }
            } else {
                MintResult::Ok(token(format!("access-{count}")))
            }
        })
    });
    let mut env = autopilot_worker_kit::env::process_env();
    env.insert("CODEX_HOME".into(), home.display().to_string());
    AppServerOptions {
        binary: binary.display().to_string(),
        cwd: home,
        env,
        model: Some("gpt-test".into()),
        sandbox: "workspace-write".into(),
        writable_roots: Vec::new(),
        config: Vec::new(),
        prompt: "Reply with exactly: hello".into(),
        images: Vec::new(),
        resume_session_id: None,
        cancel: CancellationToken::new(),
        mint,
        idle: Some(Duration::from_secs(5)),
        max: Some(Duration::from_secs(5)),
    }
}

#[tokio::test]
async fn the_bridge_injects_a_token_and_answers_the_refresh_callback() {
    let Some(binary) = fake() else { return };
    let (calls, forced) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let events = Mutex::new(Vec::new());
    let logs = Mutex::new(Vec::new());
    let result = run_codex_app_server(
        options(binary, calls.clone(), forced.clone(), None),
        &|event| events.lock().unwrap().push(event),
        &|line| logs.lock().unwrap().push(line.to_owned()),
    )
    .await
    .unwrap();
    assert_eq!(result.last_text, "hello from the fake app-server");
    assert_eq!(result.session_id.as_deref(), Some("thread-fake"));
    assert_eq!(calls.load(Ordering::SeqCst), 2, "login and the immediate refresh both mint");
    assert_eq!(forced.load(Ordering::SeqCst), 1, "the refresh callback forces a new token");
    assert!(events.lock().unwrap().iter().any(|event| matches!(event, AppServerEvent::Message(_))));
    assert!(!logs.lock().unwrap().join("\n").contains("access-"), "never log a token");
}

#[tokio::test]
async fn a_broker_refusal_during_the_callback_fails_the_run() {
    let Some(binary) = fake() else { return };
    let error = run_codex_app_server(
        options(binary, Arc::default(), Arc::default(), Some(2)),
        &|_| {},
        &|_| {},
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("needs a reconnect"), "{error}");
}

#[tokio::test]
async fn an_attached_image_is_sent_as_a_local_file() {
    let Some(binary) = fake() else { return };
    let mut options = options(binary, Arc::default(), Arc::default(), None);
    options.images = vec!["/tmp/attached.png".into()];
    let result = run_codex_app_server(options, &|_| {}, &|_| {}).await.unwrap();
    assert_eq!(result.last_text, "hello from the fake app-server");
}
