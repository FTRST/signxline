//! One real send, including the two browser visits. Run with make desktop-server-test.
#![cfg(target_os = "linux")]

#[path = "../../../../crates/signxline-mail/tests/common/mod.rs"]
mod mail;

use lopdf::{Document, Object, dictionary};
use serde_json::{Value, json};
use signxline_desktop_lib::{
    Hooks,
    dialogs::Dialogs,
    worker::WORKER_FLAG,
    workers::{Deadlines, WorkerCommand},
};
use std::{
    env, fs,
    io::Write,
    net::TcpListener,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Manager, WebviewWindow,
    ipc::{CallbackFn, InvokeBody},
    test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder},
    utils::config::{AppDirectoriesOverride, AppDirectoryOverrides},
    webview::InvokeRequest,
};

const LIMIT: Duration = Duration::from_secs(600);
const PASSWORD: &str = "Desktop-test-password-482!";
const EMAIL: &str = "admin@example.test";

fn wait<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(start.elapsed() < LIMIT, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(250));
    }
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn server_start(bin: &Path, dir: &Path) -> (Server, String, String, u16) {
    let reserve = || TcpListener::bind("127.0.0.1:0").unwrap();
    let (http, metrics, callback) = (reserve(), reserve(), reserve());
    let listen = http.local_addr().unwrap();
    let metrics_listen = metrics.local_addr().unwrap();
    let port = callback.local_addr().unwrap().port();
    let origin = format!("http://{listen}");
    let command = || {
        let mut c = Command::new(bin);
        c.current_dir(dir);
        for (name, _) in env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"SIGNXLINE_") {
                c.env_remove(name);
            }
        }
        c
    };
    // The server refuses a folder for mails that others can open.
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir.join("data/mail"))
        .unwrap();
    let master = command()
        .args(["keys", "generate-master"])
        .output()
        .unwrap();
    assert!(master.status.success());
    fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.join("data/master.key"))
        .unwrap()
        .write_all(&master.stdout)
        .unwrap();
    fs::write(
        dir.join("dev.yaml"),
        format!(
            "
server:
  listen: {listen}
  metrics_listen: {metrics_listen}
  mode: dev
store:
  url: sqlite://data/signxline.db?mode=rwc
blobs:
  kind: disk
  path: ./data/blobs
crypto:
  master_key_file: ./data/master.key
hosts:
  oauth: [127.0.0.1]
  rest: [127.0.0.1]
api:
  send_budget_secs: 120
signing:
  url: {origin}
email:
  driver: log
  dir: ./data/mail
  from: Test <sign@example.test>
log:
  level: warn
  format: pretty
"
        ),
    )
    .unwrap();
    let cli = |args: &[&str]| {
        let mut child = command()
            .args(["--config", "dev.yaml"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        if args.contains(&"--password-stdin") {
            writeln!(child.stdin.take().unwrap(), "{PASSWORD}").unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{} failed", args[0]);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    cli(&["migrate"]);
    let account = cli(&["account", "create", "--name", "Desktop"]);
    cli(&[
        "user",
        "create",
        "--account",
        &account,
        "--role",
        "admin",
        "--name",
        "Test Admin",
        "--email",
        EMAIL,
        "--password-stdin",
    ]);
    let key = cli(&[
        "integration-key",
        "create",
        "--account",
        &account,
        "--name",
        "Desktop",
        "--scope",
        "signature",
        "--redirect-uri",
        &format!("http://127.0.0.1:{port}/callback"),
    ]);
    drop((http, metrics));
    let mut server = Server(
        command()
            .args(["--config", "dev.yaml", "serve"])
            .spawn()
            .unwrap(),
    );
    wait("readyz", || {
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "server exited during startup"
        );
        curl()
            .arg(format!("{origin}/readyz"))
            .output()
            .unwrap()
            .status
            .success()
            .then_some(())
    });
    (server, origin, key, port)
}

// curl follows the form redirects and keeps the server's cookies between requests.
fn curl() -> Command {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-q",
        "--noproxy",
        "*",
        "--silent",
        "--show-error",
        "--fail",
        "--location",
        "--max-time",
        "180",
    ]);
    cmd
}
struct Browser {
    origin: String,
    jar: PathBuf,
}
impl Browser {
    fn request(&self, url: &str) -> Command {
        let mut cmd = curl();
        cmd.arg("-b")
            .arg(&self.jar)
            .arg("-c")
            .arg(&self.jar)
            .arg("-H")
            .arg(format!("Origin: {}", self.origin))
            .arg(url);
        cmd
    }
    fn read(cmd: &mut Command) -> String {
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "browser request failed: {}, {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
    fn login(&self, url: &str) {
        let mut page = Self::read(&mut self.request(url));
        for path in ["login", "consent"] {
            if path == "consent" && page.contains("handed the login to the app") {
                break;
            }
            let mut cmd = self.request(&format!("{}/oauth/{path}", self.origin));
            for name in ["request_id", "csrf"] {
                let prefix = format!("name=\"{name}\" value=\"");
                let value = page
                    .split_once(&prefix)
                    .expect("missing hidden input")
                    .1
                    .split('"')
                    .next()
                    .unwrap();
                cmd.arg("--data-urlencode").arg(format!("{name}={value}"));
            }
            if path == "login" {
                cmd.arg("--data-urlencode")
                    .arg(format!("email={EMAIL}"))
                    .arg("--data-urlencode")
                    .arg(format!("password={PASSWORD}"));
            } else {
                cmd.args(["-d", "decision=allow"]);
            }
            page = Self::read(&mut cmd);
        }
        assert!(page.contains("handed the login to the app"));
    }
    fn sign(&self, dir: &Path) {
        let prefix = format!("{}/s/", self.origin);
        let link = wait("signing mail", || {
            for file in fs::read_dir(dir.join("data/mail")).unwrap() {
                let path = file.unwrap().path();
                if path.extension().is_some_and(|x| x == "eml") {
                    let raw = fs::read_to_string(path).unwrap();
                    let body = mail::Eml::parse(&raw).part("text/plain");
                    if let Some(link) = body.split_whitespace().find(|s| s.starts_with(&prefix)) {
                        return Some(link.to_owned());
                    }
                }
            }
            None
        });
        Self::read(&mut self.request(&link));
        let sessions = format!("{}/signing/api/sessions", self.origin);
        let api = |url: &str, body: Value| {
            let mut cmd = self.request(url);
            cmd.args(["-H", "x-signxline-signing: 1"]);
            if !body.is_null() {
                cmd.args([
                    "-H",
                    "Content-Type: application/json",
                    "-d",
                    &body.to_string(),
                ]);
            }
            serde_json::from_str::<Value>(&Self::read(&mut cmd)).unwrap()
        };
        let opened = api(
            &sessions,
            json!({"kind":"link","token":&link[prefix.len()..]}),
        );
        let own = format!("{sessions}/{}", opened["id"].as_str().unwrap());
        api(&own, Value::Null);
        let disclosure = api(&format!("{own}/disclosure"), Value::Null);
        api(
            &format!("{own}/disclosure"),
            json!({"hash":disclosure["hash"]}),
        );
        api(&format!("{own}/continue"), json!({}));
        let content = api(&format!("{own}/content"), Value::Null);
        let field = content["fields"][0]["id"].as_str().unwrap();
        let image = dir.join("signature.png");
        png::Encoder::new(fs::File::create(&image).unwrap(), 1, 1)
            .write_header()
            .unwrap()
            .write_image_data(&[99])
            .unwrap();
        let response = Self::read(
            self.request(&format!("{own}/signatures/signature?method=drawn"))
                .args([
                    "-H",
                    "x-signxline-signing: 1",
                    "-H",
                    "Content-Type: image/png",
                    "--data-binary",
                ])
                .arg(format!("@{}", image.display())),
        );
        let signature: Value = serde_json::from_str(&response).unwrap();
        api(
            &format!("{own}/finish"),
            json!({"revision":content["revision"],"values":{(field):{"adopted":signature["id"]}}}),
        );
    }
}
/// A file with one empty Letter page.
fn one_page() -> Vec<u8> {
    let mut file = Document::with_version("1.7");
    let tree = file.new_object_id();
    let page = file.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => tree,
        "MediaBox" => [0, 0, 612, 792].map(Object::from).to_vec(),
    });
    let kids = dictionary! { "Type" => "Pages", "Count" => 1, "Kids" => vec![page.into()] };
    file.set_object(tree, kids);
    let root = file.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    file.trailer.set("Root", root);
    let mut bytes = Vec::new();
    file.save_to(&mut bytes).unwrap();
    bytes
}

fn call(
    window: &WebviewWindow<MockRuntime>,
    address: &str,
    command: &str,
    args: Value,
) -> Result<Value, String> {
    let request = InvokeRequest {
        cmd: command.to_owned(),
        callback: CallbackFn(0),
        error: CallbackFn(1),
        url: address.parse().unwrap(),
        body: InvokeBody::Json(args),
        headers: Default::default(),
        invoke_key: INVOKE_KEY.to_owned(),
    };
    get_ipc_response(window, request)
        .map(|body| body.deserialize().unwrap())
        .map_err(|error| match error {
            Value::String(text) => text,
            other => other.to_string(),
        })
}

struct Files(PathBuf);
impl Dialogs<MockRuntime> for Files {
    fn pick_pdf(&self, _: &AppHandle<MockRuntime>) -> Option<PathBuf> {
        Some(self.0.join("original.pdf"))
    }
    fn save_target(&self, _: &AppHandle<MockRuntime>, _: &str) -> Option<PathBuf> {
        Some(self.0.join("download.pdf"))
    }
    fn pick_key(&self, _: &AppHandle<MockRuntime>) -> Option<PathBuf> {
        unreachable!()
    }
    fn key_target(&self, _: &AppHandle<MockRuntime>, _: &str) -> Option<PathBuf> {
        unreachable!()
    }
}

fn desktop(dir: &Path, origin: &str, key: &str, port: u16, first: bool) {
    let mut context = tauri::generate_context!(test = true);
    context.config_mut().app.app_directories_override =
        Some(AppDirectoriesOverride::Directories(AppDirectoryOverrides {
            config: Some(dir.join("config")),
            data: Some(dir.join("desktop")),
            local_data: Some(dir.join("local")),
            cache: Some(dir.join("cache")),
            log: Some(dir.join("log")),
        }));
    let hooks = Hooks {
        worker: WorkerCommand {
            program: env!("CARGO_BIN_EXE_signxline-desktop").into(),
            args: vec![WORKER_FLAG.into()],
        },
        deadlines: Deadlines::all(LIMIT),
        dialogs: Arc::new(Files(dir.into())),
    };
    let login = Arc::new(Mutex::new(None));
    let pending = login.clone();
    let browser = Arc::new(Browser {
        origin: origin.into(),
        jar: dir.join(if first {
            "login.cookies"
        } else {
            "restart.cookies"
        }),
    });
    let open = move |_: &AppHandle<MockRuntime>, url: &str| {
        // The app starts accepting the callback after the opener returns.
        let url = url.to_owned();
        let browser = browser.clone();
        *pending.lock().unwrap() = Some(thread::spawn(move || browser.login(&url)));
        true
    };
    let builder = Hooks::with_test_server(mock_builder(), port);
    let mut app = signxline_desktop_lib::configure(builder, open, hooks)
        .build(context)
        .unwrap();
    #[expect(
        deprecated,
        reason = "run the setup hook once without entering the event loop"
    )]
    app.run_iteration(|_, _| {});
    let window = app.get_webview_window("main").unwrap();
    let invoke = |name, args| call(&window, "tauri://localhost", name, args);
    let run = |name, args| invoke(name, args).unwrap_or_else(|err| panic!("{name}: {err}"));
    let connected = run("connect", json!({"server":origin,"key":key}));
    login.lock().unwrap().take().unwrap().join().unwrap();
    assert_eq!(connected["loggedIn"], true);
    let list = || run("sent", json!({"start":0}));
    if !first {
        let id = fs::read_to_string(dir.join("id")).unwrap();
        let own = dir.join("desktop/sent.json");
        assert!(fs::read_to_string(&own).unwrap().contains(&id));
        // As on another computer: the server knows what this person sent.
        fs::remove_file(own).unwrap();
        let page = list();
        assert_eq!(
            (&page["total"], &page["everywhere"]),
            (&json!(1), &json!(true))
        );
        assert_eq!(page["items"][0]["id"], id);
        let view = run("envelope", json!({"id":id}));
        assert_eq!(view["signers"][0]["name"], "Test Signer");
        return;
    }
    let original = one_page();
    fs::write(dir.join("original.pdf"), &original).unwrap();
    assert_eq!(run("open_document", json!({})), "opened");
    let document = run("document", json!({}))["id"].clone();
    run(
        "set_send_entries",
        json!({
            "document": document, "revision": 1,
            "entries": {
                "subject": "Test agreement", "message": "", "inOrder": false,
                "signers": [{
                    "name": "Test Signer", "email": "signer@example.test",
                    "fields": [{"page": 1, "x": 50, "y": 50, "kind": "signature"}]
                }]
            }
        }),
    );
    let send = json!({"document":document,"revision":1,"anyway":false});
    let outcome = run("send_document", send.clone());
    assert_eq!(outcome["state"], "sent", "{outcome}");
    let id = outcome["id"].as_str().unwrap();
    assert_eq!(list()["items"][0]["id"], id);
    fs::write(dir.join("id"), id).unwrap();
    Browser {
        origin: origin.into(),
        jar: dir.join("sign.cookies"),
    }
    .sign(dir);
    let args = json!({"id":id});
    let view = wait("completed envelope with certificate", || {
        let v = run("envelope", args.clone());
        (v["canDownload"] == true).then_some(v)
    });
    assert_eq!(view["status"], "completed");
    assert_eq!(run("download", args), true);
    let pdf = Document::load(dir.join("download.pdf")).unwrap();
    assert!(pdf.get_pages().len() >= 2, "missing certificate page");
    assert!(
        pdf.objects.values().any(|obj| obj
            .as_dict()
            .is_ok_and(|d| d.has(b"ByteRange") && d.has(b"Contents"))),
        "missing seal"
    );
    assert_eq!(fs::read(dir.join("original.pdf")).unwrap(), original);
    assert_eq!(
        invoke("send_document", send).unwrap_err(),
        r#"{"kind":"alreadySent"}"#
    );
}

#[test]
#[ignore = "needs the signxline server program in SIGNXLINE_BIN"]
fn server() {
    let bin = env::var("SIGNXLINE_BIN")
        .ok()
        .filter(|s| !s.is_empty())
        .expect("set SIGNXLINE_BIN to the signxline server executable");
    // The app holds the instance lock until process exit, so the second start is a
    // process of its own.
    if let Ok(args) = env::var("DESKTOP_FIRST_LAUNCH") {
        let (dir, origin, key, port): (PathBuf, String, String, u16) =
            serde_json::from_str(&args).unwrap();
        desktop(&dir, &origin, &key, port, true);
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let (_server, origin, key, port) = server_start(&fs::canonicalize(bin).unwrap(), dir);
    let status = Command::new(env::current_exe().unwrap())
        .args(["--ignored", "--exact", "server", "--nocapture"])
        .env(
            "DESKTOP_FIRST_LAUNCH",
            json!([dir, origin, key, port]).to_string(),
        )
        .status()
        .unwrap();
    assert!(status.success());
    desktop(dir, &origin, &key, port, false);
}
