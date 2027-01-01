//! What the page may do. The files are read as they are, and the commands are
//! called through Tauri's own permission check, with the mock runtime and the
//! app's real configuration.
//!
//! Only debug builds of Tauri name the missing permission in a refusal, so these
//! tests don't pass with `--release`.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use lopdf::{Document, Object, dictionary};
use serde_json::{Value, json};
use signxline_desktop_lib::Hooks;
use signxline_desktop_lib::dialogs::Dialogs;
use signxline_desktop_lib::worker::WORKER_FLAG;
use signxline_desktop_lib::workers::{Deadlines, WorkerCommand};
use tauri::ipc::{CallbackFn, CapabilityBuilder, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::utils::config::{AppDirectoriesOverride, AppDirectoryOverrides};
use tauri::webview::InvokeRequest;
use tauri::{
    App, AppHandle, Config, Context, Manager, Runtime, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tempfile::TempDir;

const OWN_ADDRESS: &str = if cfg!(windows) {
    "http://tauri.localhost"
} else {
    "tauri://localhost"
};

fn read(path: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

fn read_json(path: &str) -> Value {
    serde_json::from_str(&read(path)).unwrap()
}

/// The items of the one list in `source` that begins with `start`, sorted. Each
/// must have the given text around it, so nothing is overlooked.
fn list(source: &str, start: &str, before: &str, after: &str) -> Vec<String> {
    let parts: Vec<&str> = source.split(start).collect();
    assert_eq!(parts.len(), 2, "{start} must be there once");
    let (items, _) = parts[1].split_once(']').unwrap();
    let mut items: Vec<String> = items
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| {
            item.strip_prefix(before)
                .and_then(|item| item.strip_suffix(after))
                .unwrap_or_else(|| panic!("unexpected item: {item}"))
                .to_owned()
        })
        .collect();
    items.sort();
    items
}

/// The commands in `build.rs`.
fn commands() -> Vec<String> {
    let commands = list(&read("build.rs"), "COMMANDS: &[&str] = &[", "\"", "\"");
    assert!(!commands.is_empty());
    commands
}

fn permission(command: &str) -> String {
    format!("allow-{}", command.replace('_', "-"))
}

#[test]
fn capability_is_exactly_the_commands() {
    let commands = commands();
    let registered = list(
        &read("src/lib.rs").replace("server::commands::", "commands::"),
        "generate_handler![",
        "commands::",
        "",
    );
    assert_eq!(registered, commands);

    let mut capability = read_json("capabilities/main.json");
    let fields = capability.as_object_mut().unwrap();
    fields.remove("$schema");
    fields.remove("description");
    // Every other field is compared, so there is no remote address either.
    let permissions: Vec<String> = commands.iter().map(|name| permission(name)).collect();
    let expected = json!({
        "identifier": "main",
        "local": true,
        "windows": ["main"],
        "permissions": permissions,
    });
    assert_eq!(capability, expected);
}

#[test]
fn there_is_one_capability_file() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    let names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["main.json"]);
}

/// The mock runtime never calls the two handlers, so this looks at the source: a
/// second window, or one without them, could go anywhere.
#[test]
fn window_is_built_in_one_place() {
    let mut source = String::new();
    let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            // Left by tools. Without `#[path]`, which is refused below, no module
            // can be in there.
            if path.file_name().unwrap().to_string_lossy().starts_with('.') {
                continue;
            }
            // Not `is_dir`: a link isn't followed, and fails below.
            if entry.file_type().unwrap().is_dir() {
                folders.push(path);
                continue;
            }
            assert!(
                path.extension().is_some_and(|extension| extension == "rs"),
                "{}",
                path.display()
            );
            source += &fs::read_to_string(path).unwrap();
        }
    }

    // Also finds `WebviewWindowBuilder`.
    let parts: Vec<&str> = source.split("WindowBuilder::").collect();
    assert_eq!(parts.len(), 2, "one window, built in one place");
    for other in [
        "WebviewBuilder",
        "WindowBuilder as",
        "from_config(",
        "#[path",
        "include!(",
    ] {
        assert!(!source.contains(other), "{other}");
    }
    let (window, _) = parts[1].split_once(".build()").unwrap();
    assert!(window.starts_with("new(app, \"main\", "), "{window}");
    for handler in [".on_navigation(", ".on_new_window("] {
        assert_eq!(window.matches(handler).count(), 1, "{handler}");
    }
    assert!(window.contains(".on_new_window(|_, _| NewWindowResponse::Deny)"));
}

/// Only Windows calls this hook, right before the app ends, so no test can see
/// it. The plugin's own one would leave the app without a window if the
/// installer can't be started.
#[test]
fn updater_does_not_hide_the_window() {
    let source = read("src/update.rs");
    let (code, _) = source.split_once("#[cfg(test)]").unwrap();
    // One updater, so there is none with the plugin's hook.
    let parts: Vec<&str> = code.split(".updater_builder()").collect();
    assert_eq!(parts.len(), 2, "one updater, made in one place");
    assert!(!code.contains(".updater()"));
    let (builder, _) = parts[1].split_once(".build()").unwrap();
    // By line, because a checkout on Windows can have other line ends.
    assert!(
        builder
            .lines()
            .any(|line| line.trim() == ".on_before_exit(|| {})")
    );
    assert_eq!(code.matches(".on_before_exit(").count(), 1);
}

/// Tauri merges a file for the platform into `tauri.conf.json` without being
/// asked, and reads other formats. Any of them could loosen the policy below.
#[test]
fn there_is_no_other_configuration() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut names = vec!["tauri.conf.json5".to_owned(), "Tauri.toml".to_owned()];
    for platform in ["linux", "windows", "macos"] {
        names.push(format!("tauri.{platform}.conf.json"));
        names.push(format!("tauri.{platform}.conf.json5"));
        names.push(format!("Tauri.{platform}.toml"));
    }
    for name in names {
        assert!(!dir.join(&name).exists(), "{name}");
    }
    assert!(dir.join("tauri.conf.json").exists());

    // The one that a release adds doesn't touch the window or the policy.
    let release = read_json("tauri.release.conf.json");
    assert!(release.is_object() && release.get("app").is_none());
}

#[test]
fn policy_is_strict() {
    let config = read_json("tauri.conf.json");
    let app = config["app"].as_object().unwrap();
    // A window in the configuration would have no navigation handler.
    assert_eq!(app["windows"], json!([]));
    assert!(matches!(
        app.get("withGlobalTauri"),
        None | Some(Value::Bool(false))
    ));

    // No other field: not a second policy for development, no capabilities
    // beside the file, and none of the options that loosen the policy.
    let security = app["security"].as_object().unwrap();
    let mut fields: Vec<&String> = security.keys().collect();
    fields.sort();
    assert_eq!(fields, ["csp", "freezePrototype"]);
    assert_eq!(security["freezePrototype"], json!(true));

    let mut directives: Vec<(&str, Vec<&str>)> = security["csp"]
        .as_str()
        .unwrap()
        .split(';')
        .map(|directive| {
            let mut words = directive.split_whitespace();
            (words.next().unwrap(), words.collect())
        })
        .collect();
    directives.sort();
    let expected = [
        ("base-uri", vec!["'none'"]),
        // Tauri's own addresses for messages.
        ("connect-src", vec!["ipc:", "http://ipc.localhost"]),
        ("default-src", vec!["'self'"]),
        ("form-action", vec!["'none'"]),
        ("object-src", vec!["'none'"]),
    ];
    assert_eq!(directives, expected);
}

/// The log of all apps in this process, because only the first can set it. The
/// folder is below `target`, and what an earlier run left there is removed.
static LOGS: LazyLock<PathBuf> = LazyLock::new(|| {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("security-logs");
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    dir
});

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

/// Dialogs that show nothing: the person always chooses these files.
struct TestDialogs {
    pdf: PathBuf,
    /// The file for a seal key. Without one, the person cancels.
    key: Mutex<Option<PathBuf>>,
    /// How often the person was asked for a file.
    shown: AtomicUsize,
}

impl<R: Runtime> Dialogs<R> for TestDialogs {
    fn pick_pdf(&self, _app: &AppHandle<R>) -> Option<PathBuf> {
        self.shown.fetch_add(1, Ordering::Relaxed);
        Some(self.pdf.clone())
    }

    /// Beside the file, with the name that is offered.
    fn save_target(&self, _app: &AppHandle<R>, name: &str) -> Option<PathBuf> {
        self.shown.fetch_add(1, Ordering::Relaxed);
        Some(self.pdf.with_file_name(name))
    }

    fn pick_key(&self, _app: &AppHandle<R>) -> Option<PathBuf> {
        self.shown.fetch_add(1, Ordering::Relaxed);
        self.key.lock().unwrap().clone()
    }

    fn key_target(&self, _app: &AppHandle<R>, _name: &str) -> Option<PathBuf> {
        self.shown.fetch_add(1, Ordering::Relaxed);
        self.key.lock().unwrap().clone()
    }
}

/// The built app as the worker.
fn own_worker() -> WorkerCommand {
    WorkerCommand {
        program: env!("CARGO_BIN_EXE_signxline-desktop").into(),
        args: vec![OsString::from(WORKER_FLAG)],
    }
}

/// With deadlines that are long enough for any machine.
fn hooks(dialogs: Arc<TestDialogs>, worker: WorkerCommand) -> Hooks<MockRuntime> {
    Hooks {
        worker,
        deadlines: Deadlines::all(Duration::from_secs(600)),
        dialogs,
    }
}

struct TestApp {
    app: App<MockRuntime>,
    /// The addresses that would have been opened in the browser.
    opened: Arc<Mutex<Vec<String>>>,
    dialogs: Arc<TestDialogs>,
    config_dir: PathBuf,
    _dir: TempDir,
}

impl TestApp {
    /// The app as `run` starts it, but with the mock runtime, its own folders,
    /// another version and no browser.
    fn start() -> Self {
        Self::start_with(|_| {})
    }

    /// The same with an updater, as in a release. Nothing answers at its
    /// address.
    fn start_with_updater() -> Self {
        Self::start_with(|config| {
            let updater = json!({
                "pubkey": "a key",
                "endpoints": ["https://127.0.0.1:1/latest.json"],
                "requireSignedVersion": true,
            });
            config.plugins.0.insert("updater".to_owned(), updater);

            // With this feature, the app looks for updates at once and not after some
            // seconds. A test that asks for a check meanwhile would be told that one
            // is running.
            if cfg!(feature = "update-test") {
                let Some(AppDirectoriesOverride::Directories(dirs)) =
                    &config.app.app_directories_override
                else {
                    unreachable!("`start_with` sets it");
                };
                let dir = dirs.config.as_ref().unwrap();
                fs::create_dir_all(dir).unwrap();
                fs::write(dir.join("settings.json"), r#"{ "auto_check": false }"#).unwrap();
            }
        })
    }

    fn start_with(change: impl FnOnce(&mut Config)) -> Self {
        Self::start_with_worker(change, own_worker())
    }

    #[expect(
        deprecated,
        reason = "`run_iteration` is the way to run the setup hook without waiting for the end"
    )]
    fn start_with_worker(change: impl FnOnce(&mut Config), worker: WorkerCommand) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");

        let mut context: Context<MockRuntime> = tauri::generate_context!(test = true);
        context.package_info_mut().version = "9.8.7".parse().unwrap();
        // All of them, so that nothing is written to the developer's folders.
        context.config_mut().app.app_directories_override =
            Some(AppDirectoriesOverride::Directories(AppDirectoryOverrides {
                config: Some(config_dir.clone()),
                data: Some(dir.path().join("data")),
                local_data: Some(dir.path().join("local-data")),
                cache: Some(dir.path().join("cache")),
                log: Some(LOGS.clone()),
            }));
        change(context.config_mut());

        let opened = Arc::new(Mutex::new(Vec::new()));
        let recorder = opened.clone();
        let open_url = move |_: &AppHandle<MockRuntime>, url: &str| {
            recorder.lock().unwrap().push(url.to_owned());
            true
        };
        let pdf = dir.path().join("test-form.pdf");
        fs::write(&pdf, one_page()).unwrap();
        let dialogs = Arc::new(TestDialogs {
            pdf,
            key: Mutex::new(None),
            shown: AtomicUsize::new(0),
        });
        let hooks = hooks(dialogs.clone(), worker);
        let builder = signxline_desktop_lib::configure(mock_builder(), open_url, hooks);

        // One after the other, so that nothing is logged while the first app
        // sets the log.
        static STARTING: Mutex<()> = Mutex::new(());
        let guard = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut app = builder.build(context).unwrap();
        app.run_iteration(|_, _| {});
        drop(guard);

        Self {
            app,
            opened,
            dialogs,
            config_dir,
            _dir: dir,
        }
    }

    fn window(&self) -> WebviewWindow<MockRuntime> {
        self.app.get_webview_window("main").unwrap()
    }

    /// Calls a command from the app's window.
    fn call(&self, command: &str, args: Value) -> Result<Value, String> {
        call(&self.window(), OWN_ADDRESS, command, args)
    }

    /// Calls a command, which must get past the permissions and answer.
    fn assert_allowed(&self, command: &str) {
        let result = self.call(command, args(command));
        match command {
            "connection"
            | "connect"
            | "choose_account"
            | "cancel_connect"
            | "disconnect"
            | "open_console"
            | "send_entries"
            | "set_send_entries"
            | "discard_send_entries"
            | "send_document"
            | "cancel_send"
            | "cancel_download"
            | "check_send"
            | "forget_send"
            | "send_draft"
            | "new_sent_list"
            | "sent"
            | "envelope"
            | "download" => {
                if let Err(e) = result {
                    assert!(
                        serde_json::from_str::<Value>(&e).is_ok_and(|v| v["kind"].is_string()),
                        "{command}: {e}"
                    )
                }
            }
            // Their own answer in a build without an updater.
            "check_for_update" | "install_update" => {
                assert_eq!(result, Err(r#"{"kind":"other"}"#.to_owned()), "{command}");
            }
            _ => assert!(result.is_ok(), "{command}: {result:?}"),
        }
    }
}

/// Calls a command the way a page with this address does. An error that isn't
/// text is returned as JSON.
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

/// Arguments that every command takes when all are called in the order of the
/// list: a document is open once `open_document` was called.
fn args(command: &str) -> Value {
    match command {
        "connect" => json!({"server":"invalid","key":"invalid"}),
        "choose_account" | "check_send" | "forget_send" | "send_draft" | "envelope"
        | "download" => {
            json!({"id":"../invalid"})
        }
        "sent" => json!({"start":0}),
        "disconnect" => json!({"forgetSent":false}),
        "send_document" => json!({"document":0,"revision":1,"anyway":false}),
        "send_entries" | "discard_send_entries" => json!({"document":0}),
        "set_send_entries" => {
            json!({"document":0,"revision":1,"entries":{"signers":[],"subject":"","message":"","inOrder":false}})
        }
        "close_document" => json!({ "force": false }),
        "import_seal_key" => json!({ "filePassword": "", "passphrase": "0123456789" }),
        "make_seal_key" => json!({ "name": "A Test", "email": null, "passphrase": "0123456789" }),
        // No file has this one.
        "open_dropped" => json!({ "token": "0".repeat(32) }),
        "page_error" => json!({ "text": "from a test" }),
        "page_image" => json!({ "document": 1, "page": 1, "width": 100 }),
        "save_copy" => json!({ "document": 1, "seal": false, "passphrase": null }),
        "set_auto_check" => json!({ "enabled": true }),
        "set_signature" => json!({ "which": "signature", "png": [1, 2, 3] }),
        "set_values" => json!({ "document": 1, "values": { "fields": {}, "placed": [] } }),
        "install_update" => json!({ "version": "1.3.0" }),
        "watch" => json!({ "channel": "__CHANNEL__:7" }),
        _ => json!({}),
    }
}

#[test]
fn every_listed_command_is_allowed() {
    let app = TestApp::start();
    assert_eq!(app.app.webview_windows().len(), 1);
    for command in commands() {
        app.assert_allowed(&command);
    }
}

#[test]
fn commands_answer() {
    let app = TestApp::start();
    let info = json!({
        "version": "9.8.7",
        "platform": std::env::consts::OS,
        "updates": "off",
    });
    assert_eq!(app.call("app_info", json!({})), Ok(info));
    let state = app.call("get_update_state", json!({}));
    assert_eq!(state, Ok(json!({ "state": "idle" })));

    let get = || app.call("get_settings", json!({})).unwrap();
    assert_eq!(get(), json!({ "autoCheck": true }));
    let result = app.call("set_auto_check", json!({ "enabled": false }));
    assert_eq!(result, Ok(Value::Null));
    assert_eq!(get(), json!({ "autoCheck": false }));
    // It is saved, and in the test's own folder.
    let file = fs::read_to_string(app.config_dir.join("settings.json")).unwrap();
    assert!(file.contains(r#""auto_check": false"#), "{file}");
}

#[test]
fn document_commands_answer() {
    let app = TestApp::start();
    let no_document = Err(r#"{"kind":"noDocument"}"#.to_owned());
    assert_eq!(app.call("document", json!({})), Ok(Value::Null));
    let image = json!({ "document": 1, "page": 1, "width": 100 });
    assert_eq!(app.call("page_image", image.clone()), no_document);

    assert_eq!(app.call("open_document", json!({})), Ok(json!("opened")));
    let view = app.call("document", json!({})).unwrap();
    // The name without its folder.
    assert_eq!(view["name"], json!("test-form.pdf"));
    assert_eq!(view["pages"].as_array().unwrap().len(), 1);
    assert_eq!(view["unsaved"], json!(false));
    let png = app.call("page_image", image).unwrap();
    let start = json!([0x89, 0x50, 0x4E, 0x47]);
    assert_eq!(png.as_array().unwrap()[..4], start.as_array().unwrap()[..]);

    assert_eq!(view["id"], json!(1));
    let check = json!({
        "page": 1,
        "rect": { "x": 10, "y": 10, "width": 20, "height": 20 },
        "kind": "check",
    });
    let values = json!({ "document": 1, "values": { "fields": {}, "placed": [check] } });
    assert_eq!(app.call("set_values", values), Ok(Value::Null));
    // Without a dialog, which would come before the question about the work.
    let shown = || app.dialogs.shown.load(Ordering::Relaxed);
    assert_eq!(shown(), 1);
    assert_eq!(app.call("open_document", json!({})), Ok(json!("unsaved")));
    assert_eq!(shown(), 1);
    let close = |force: bool| app.call("close_document", json!({ "force": force }));
    assert_eq!(close(false), Ok(json!("unsaved")));
    assert_eq!(close(true), Ok(json!("closed")));
    assert_eq!(app.call("document", json!({})), Ok(Value::Null));

    // What can't be read is refused without quoting it.
    assert_eq!(app.call("open_document", json!({})), Ok(json!("opened")));
    let view = app.call("document", json!({})).unwrap();
    assert_eq!(view["id"], json!(2));
    assert_eq!(view["unsaved"], json!(false));
    let bad = json!({ "fields": { "a": "secret-value-1" }, "placed": [] });
    let bad = json!({ "document": 2, "values": bad });
    let refused = Err(r#"{"kind":"refused"}"#.to_owned());
    assert_eq!(app.call("set_values", bad), refused);
    // But it is work that the app doesn't have.
    let view = app.call("document", json!({})).unwrap();
    assert_eq!(view["unsaved"], json!(true));

    let log = fs::read_to_string(LOGS.join("signxline.log")).unwrap();
    for end in [
        "page_image failed: NoDocument",
        "set_values failed: Refused",
    ] {
        assert!(log.lines().any(|line| line.ends_with(end)), "{log}");
    }
    for content in ["test-form", "secret-value-1"] {
        assert!(!log.contains(content), "{content} is in the log");
    }
}

/// The page can't open anything with a token that the app didn't give it.
#[test]
fn open_dropped_answers() {
    let app = TestApp::start();
    let token = json!({ "token": "0123456789abcdef0123456789abcdef" });
    assert_eq!(app.call("open_dropped", token), Ok(json!("gone")));
    assert_eq!(app.call("document", json!({})), Ok(Value::Null));

    let log = fs::read_to_string(LOGS.join("signxline.log")).unwrap();
    assert!(!log.contains("0123456789abcdef"), "the token is in the log");
}

#[test]
fn save_copy_answers() {
    let app = TestApp::start();
    assert_eq!(app.call("open_document", json!({})), Ok(json!("opened")));
    let check = json!({
        "page": 1,
        "rect": { "x": 10, "y": 10, "width": 20, "height": 20 },
        "kind": "check",
    });
    let values = json!({ "document": 1, "values": { "fields": {}, "placed": [check] } });
    assert_eq!(app.call("set_values", values), Ok(Value::Null));
    let is_unsaved = || app.call("document", json!({})).unwrap()["unsaved"].clone();
    assert_eq!(is_unsaved(), json!(true));

    let save = |document: u32| {
        let args = json!({ "document": document, "seal": false, "passphrase": null });
        app.call("save_copy", args)
    };
    let shown = || app.dialogs.shown.load(Ordering::Relaxed);
    let no_document = Err(r#"{"kind":"noDocument"}"#.to_owned());
    assert_eq!(save(2), no_document);
    assert_eq!(shown(), 1, "only for the file to open");
    assert_eq!(is_unsaved(), json!(true));
    assert_eq!(save(1), Ok(json!("saved")));
    assert_eq!(shown(), 2);
    assert_eq!(is_unsaved(), json!(false));
    let copy = app.dialogs.pdf.with_file_name("test-form-signed.pdf");
    assert!(fs::read(&copy).unwrap().starts_with(b"%PDF-"));

    // A folder is where the copy should be.
    fs::remove_file(&copy).unwrap();
    fs::create_dir(&copy).unwrap();
    assert_eq!(save(1), Err(r#"{"kind":"unwritable"}"#.to_owned()));

    let log = fs::read_to_string(LOGS.join("signxline.log")).unwrap();
    for end in [
        "save_copy failed: NoDocument",
        "save_copy failed: Unwritable",
    ] {
        assert!(log.lines().any(|line| line.ends_with(end)), "{log}");
    }
    for content in ["test-form", "-signed", "%PDF-"] {
        assert!(!log.contains(content), "{content} is in the log");
    }
}

#[test]
fn sealed_copy_answers() {
    const RIGHT: &str = "sealing-words-1";
    const WRONG: &str = "mistaken-words-1";

    let app = TestApp::start();
    assert_eq!(app.call("open_document", json!({})), Ok(json!("opened")));
    let check = json!({
        "page": 1,
        "rect": { "x": 10, "y": 10, "width": 20, "height": 20 },
        "kind": "check",
    });
    let values = json!({ "document": 1, "values": { "fields": {}, "placed": [check] } });
    assert_eq!(app.call("set_values", values), Ok(Value::Null));
    let is_unsaved = || app.call("document", json!({})).unwrap()["unsaved"].clone();
    let shown = || app.dialogs.shown.load(Ordering::Relaxed);
    let copy = app.dialogs.pdf.with_file_name("test-form-signed.pdf");
    let assert_not_saved = || {
        assert_eq!(shown(), 1, "only for the file to open");
        assert!(!copy.exists());
        assert_eq!(is_unsaved(), json!(true));
    };

    let save = |passphrase: Value| {
        let args = json!({ "document": 1, "seal": true, "passphrase": passphrase });
        app.call("save_copy", args)
    };
    let assert_refused = |passphrase: Value, kind: &str| {
        let error: Value = serde_json::from_str(&save(passphrase).unwrap_err()).unwrap();
        let expected = json!({ "kind": "sealKey", "error": { "kind": kind } });
        assert_eq!(error, expected);
        assert_not_saved();
    };
    assert_refused(json!(RIGHT), "noKey");
    let args = json!({ "name": "Seal Name 3", "email": null, "passphrase": RIGHT });
    assert_eq!(app.call("make_seal_key", args), Ok(Value::Null));
    assert_refused(Value::Null, "wrongPassphrase");
    assert_refused(json!(WRONG), "wrongPassphrase");

    // One that doesn't say whether to seal must not give a copy without a seal.
    for args in [
        json!({ "document": 1 }),
        json!({ "document": 1, "seal": null }),
        json!({ "document": 1, "passphrase": RIGHT }),
    ] {
        let error = app.call("save_copy", args).unwrap_err();
        let start = "invalid args `seal` for command `save_copy`";
        assert!(error.starts_with(start), "{error}");
        assert_not_saved();
    }

    assert_eq!(save(json!(RIGHT)), Ok(json!("saved")));
    assert_eq!(shown(), 2);
    assert_eq!(is_unsaved(), json!(false));
    let bytes = fs::read(&copy).unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    let key = b"/ByteRange[";
    assert!(bytes.windows(key.len()).any(|part| part == key), "no seal");

    let log = fs::read_to_string(LOGS.join("signxline.log")).unwrap();
    for end in [
        "save_copy failed: SealKey: NoKey",
        "save_copy failed: SealKey: WrongPassphrase",
    ] {
        assert!(log.lines().any(|line| line.ends_with(end)), "{log}");
    }
    for content in [RIGHT, WRONG, "Seal Name 3", "test-form"] {
        assert!(!log.contains(content), "{content} is in the log");
    }
}

/// The other reasons for a refusal come first, as with a passphrase.
#[test]
fn seal_without_passphrase_is_refused() {
    let app = TestApp::start();
    let copy = app.dialogs.pdf.with_file_name("test-form-signed.pdf");
    let assert_refused = |document: u32, expected: Value, shown: usize| {
        let args = json!({ "document": document, "seal": true, "passphrase": null });
        let error = app.call("save_copy", args).unwrap_err();
        let error: Value = serde_json::from_str(&error).unwrap();
        assert_eq!(error, expected);
        // Only for the file to open.
        assert_eq!(app.dialogs.shown.load(Ordering::Relaxed), shown);
        assert!(!copy.exists());
    };
    assert_refused(1, json!({ "kind": "noDocument" }), 0);

    assert_eq!(app.call("open_document", json!({})), Ok(json!("opened")));
    assert_refused(2, json!({ "kind": "noDocument" }), 1);

    let set = |values: Value| {
        let args = json!({ "document": 1, "values": values });
        app.call("set_values", args)
    };
    let refused = Err(r#"{"kind":"refused"}"#.to_owned());
    let bad = json!({ "fields": { "a": "unreadable" }, "placed": [] });
    assert_eq!(set(bad), refused);
    assert_refused(1, json!({ "kind": "refused" }), 1);

    let check = json!({
        "page": 1,
        "rect": { "x": 10, "y": 10, "width": 20, "height": 20 },
        "kind": "check",
    });
    let good = json!({ "fields": {}, "placed": [check] });
    assert_eq!(set(good), Ok(Value::Null));
    let expected = json!({ "kind": "sealKey", "error": { "kind": "wrongPassphrase" } });
    assert_refused(1, expected, 1);
    let view = app.call("document", json!({})).unwrap();
    assert_eq!(view["unsaved"], json!(true));
}

/// Whoever wants no seal gets none, and the key isn't even opened.
#[test]
fn a_passphrase_without_seal_is_not_used() {
    const PASSPHRASE: &str = "unneeded-words-1";
    const SEAL: &[u8] = b"/ByteRange";

    let app = TestApp::start();
    let args = json!({ "name": "Seal Name 4", "email": null, "passphrase": PASSPHRASE });
    assert_eq!(app.call("make_seal_key", args), Ok(Value::Null));
    // Opening the key writes the certificates again if they are missing.
    let folder = app.app.path().app_data_dir().unwrap();
    let certificates = folder.join("seal-key.pem");
    fs::remove_file(&certificates).unwrap();
    let key = || fs::read(folder.join("seal-key.p12")).unwrap();
    let before = key();

    assert_eq!(app.call("open_document", json!({})), Ok(json!("opened")));
    let check = json!({
        "page": 1,
        "rect": { "x": 10, "y": 10, "width": 20, "height": 20 },
        "kind": "check",
    });
    let values = json!({ "document": 1, "values": { "fields": {}, "placed": [check] } });
    assert_eq!(app.call("set_values", values), Ok(Value::Null));
    let save = |seal: bool| {
        let args = json!({ "document": 1, "seal": seal, "passphrase": PASSPHRASE });
        app.call("save_copy", args)
    };
    let copy = app.dialogs.pdf.with_file_name("test-form-signed.pdf");
    let has_seal = || {
        let bytes = fs::read(&copy).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        bytes.windows(SEAL.len()).any(|part| part == SEAL)
    };

    assert_eq!(save(false), Ok(json!("saved")));
    assert!(!has_seal());
    assert!(!certificates.exists(), "the key was opened");
    assert!(key() == before, "the key file changed");

    // The same passphrase does open the key, so the checks above can fail. At first
    // nobody could be shown whose key it is, so the app asks again.
    let error: Value = serde_json::from_str(&save(true).unwrap_err()).unwrap();
    let expected = json!({ "kind": "sealKey", "error": { "kind": "otherCertificate" } });
    assert_eq!(error, expected);
    assert!(certificates.is_file());
    assert!(!has_seal());
    assert_eq!(save(true), Ok(json!("saved")));
    assert!(has_seal());
    assert!(certificates.is_file());

    let log = fs::read_to_string(LOGS.join("signxline.log")).unwrap();
    assert!(!log.contains(PASSPHRASE), "the passphrase is in the log");
}

#[test]
fn seal_key_commands_answer() {
    let app = TestApp::start();
    let shown = || app.dialogs.shown.load(Ordering::Relaxed);
    let info = || app.call("seal_key", json!({}));
    assert_eq!(info(), Ok(Value::Null));
    // There is nothing to export, so the person isn't asked where to.
    let export = || app.call("export_seal_key", json!({}));
    assert_eq!(export(), Ok(json!("noKey")));
    assert_eq!(shown(), 0);

    let make = |passphrase: &str| {
        let args = json!({
            "name": "Seal Name 1",
            "email": "seal-1@example.com",
            "passphrase": passphrase,
        });
        app.call("make_seal_key", args)
    };
    let too_short = Err(r#"{"kind":"tooShort"}"#.to_owned());
    assert_eq!(make("secret-1"), too_short);
    assert_eq!(info(), Ok(Value::Null));
    assert_eq!(make("secret-phrase-1"), Ok(Value::Null));
    let found = info().unwrap();
    assert_eq!(found["subject"], json!("Seal Name 1"));
    assert_eq!(found["issuer"], json!("Seal Name 1"));
    assert_eq!(found["selfSigned"], json!(true));
    assert!(found["notAfter"].as_str().unwrap().ends_with('Z'));

    assert_eq!(export(), Ok(json!("cancelled")));
    assert_eq!(shown(), 1);
    let import = |passphrase: &str| {
        let args = json!({ "filePassword": "file-secret-1", "passphrase": passphrase });
        app.call("import_seal_key", args)
    };
    assert_eq!(import("secret-phrase-1"), Ok(json!("cancelled")));
    assert_eq!(shown(), 2);
    assert_eq!(import("secret-1"), too_short);
    assert_eq!(shown(), 2, "the passphrase comes first");
    assert_eq!(info(), Ok(found), "the key is still there");

    let delete = || app.call("delete_seal_key", json!({}));
    assert_eq!(delete(), Ok(json!("done")));
    assert_eq!(info(), Ok(Value::Null));
    assert_eq!(delete(), Ok(json!("noKey")));

    let log = fs::read_to_string(LOGS.join("signxline.log")).unwrap();
    for end in [
        "make_seal_key failed: TooShort",
        "import_seal_key failed: TooShort",
    ] {
        assert!(log.lines().any(|line| line.ends_with(end)), "{log}");
    }
    for content in ["secret-1", "secret-phrase-1", "Seal Name 1", "seal-1@"] {
        assert!(!log.contains(content), "{content} is in the log");
    }
}

/// There may be no other copy of the key.
#[test]
fn a_copy_never_replaces_the_seal_key() {
    let app = TestApp::start();
    let args = json!({ "name": "A Test", "email": null, "passphrase": "0123456789" });
    assert_eq!(app.call("make_seal_key", args), Ok(Value::Null));
    assert_eq!(app.call("open_document", json!({})), Ok(json!("opened")));
    let args = json!({ "document": 1, "seal": false, "passphrase": null });
    let save = || app.call("save_copy", args.clone());

    // The dialog gives this name, which is the key's file here.
    let target = app.dialogs.pdf.with_file_name("test-form-signed.pdf");
    let folder = app.app.path().app_data_dir().unwrap();
    for own in ["seal-key.p12", "seal-key.pem"] {
        let own = folder.join(own);
        let before = fs::read(&own).unwrap();
        fs::hard_link(&own, &target).unwrap();
        assert_eq!(save(), Err(r#"{"kind":"isKeyFile"}"#.to_owned()));
        assert!(fs::read(&own).unwrap() == before);
        assert!(fs::read(&target).unwrap() == before);
        fs::remove_file(&target).unwrap();
    }
    assert_eq!(save(), Ok(json!("saved")));
}

/// Also under another name of the same file.
#[test]
fn the_seal_key_never_replaces_the_open_document() {
    let app = TestApp::start();
    let args = json!({ "name": "A Test", "email": null, "passphrase": "0123456789" });
    assert_eq!(app.call("make_seal_key", args), Ok(Value::Null));
    assert_eq!(app.call("open_document", json!({})), Ok(json!("opened")));

    let pdf = app.dialogs.pdf.clone();
    let before = fs::read(&pdf).unwrap();
    let link = pdf.with_file_name("another-name.pdf");
    fs::hard_link(&pdf, &link).unwrap();
    let export = |target: &Path| {
        *app.dialogs.key.lock().unwrap() = Some(target.to_owned());
        app.call("export_seal_key", json!({}))
    };
    let is_original = Err(r#"{"kind":"isOriginal"}"#.to_owned());
    for target in [&pdf, &link] {
        assert_eq!(export(target), is_original, "{}", target.display());
        assert!(fs::read(target).unwrap() == before);
    }

    // Any other file can be replaced, also while the document is open.
    let other = pdf.with_file_name("other.p12");
    fs::write(&other, "old").unwrap();
    assert_eq!(export(&other), Ok(json!("done")));
    assert!(fs::read(&other).unwrap() != b"old");
    assert!(fs::read(&pdf).unwrap() == before);
}

/// The same while the document is only being opened. Its worker is a script that waits
/// until the test is done.
#[cfg(unix)]
#[test]
fn the_seal_key_never_replaces_a_document_that_is_being_opened() {
    let dir = tempfile::tempdir().unwrap();
    let (begun, done) = (dir.path().join("begun"), dir.path().join("done"));
    // It ends after some minutes too, or it would outlive a test that was stopped.
    let script = r#": > "$0"; i=0
        until [ -e "$1" ] || [ $i -ge 6000 ]; do /bin/sleep 0.1; i=$((i + 1)); done"#;
    let worker = WorkerCommand {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into(), (&begun).into(), (&done).into()],
    };
    let app = TestApp::start_with_worker(|_| {}, worker);
    let args = json!({ "name": "A Test", "email": null, "passphrase": "0123456789" });
    assert_eq!(app.call("make_seal_key", args), Ok(Value::Null));

    let pdf = app.dialogs.pdf.clone();
    let before = fs::read(&pdf).unwrap();
    *app.dialogs.key.lock().unwrap() = Some(pdf.clone());
    let window = app.window();
    let open = move || call(&window, OWN_ADDRESS, "open_document", json!({}));
    let opening = std::thread::spawn(open);
    // The app knows the file before it starts the worker. An app that never starts one
    // answers instead.
    while !begun.exists() && !opening.is_finished() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let result = app.call("export_seal_key", json!({}));
    let after = fs::read(&pdf).unwrap();
    // Before anything can fail, or the thread would wait on.
    fs::write(&done, "").unwrap();
    let opened = opening.join().unwrap();

    assert!(begun.exists());
    assert_eq!(result, Err(r#"{"kind":"isOriginal"}"#.to_owned()));
    assert!(after == before);
    assert_eq!(opened, Err(r#"{"kind":"crashed"}"#.to_owned()));
}

/// With a file that the person chooses. No path, name or passphrase gets into the
/// log, whether it works or not.
#[test]
fn seal_key_files_are_not_logged() {
    let app = TestApp::start();
    let folder = app.dialogs.pdf.with_file_name("key-folder-1");
    fs::create_dir(&folder).unwrap();
    let choose = |path: PathBuf| *app.dialogs.key.lock().unwrap() = Some(path);
    let info = || app.call("seal_key", json!({}));
    let export = || app.call("export_seal_key", json!({}));
    let import = |file_password: &str| {
        let args = json!({ "filePassword": file_password, "passphrase": "new-phrase-1" });
        app.call("import_seal_key", args)
    };
    let failed = |kind: &str| Err(format!(r#"{{"kind":"{kind}"}}"#));

    let args = json!({
        "name": "Seal Name 2",
        "email": "seal-2@example.com",
        "passphrase": "first-phrase-1",
    });
    assert_eq!(app.call("make_seal_key", args), Ok(Value::Null));
    let made = info().unwrap();

    let file = folder.join("key-file-1.p12");
    choose(file.clone());
    assert_eq!(export(), Ok(json!("done")));
    assert!(file.is_file());
    choose(folder.join("missing-1").join("key-file-1.p12"));
    assert_eq!(export(), failed("io"));
    assert_eq!(import("first-phrase-1"), failed("io"));

    choose(file);
    assert_eq!(app.call("delete_seal_key", json!({})), Ok(json!("done")));
    assert_eq!(import("wrong-phrase-1"), failed("wrongPassphrase"));
    assert_eq!(info(), Ok(Value::Null));
    assert_eq!(import("first-phrase-1"), Ok(json!("done")));
    assert_eq!(info(), Ok(made));

    let log = fs::read_to_string(LOGS.join("signxline.log")).unwrap();
    for end in [
        "export_seal_key failed: Io",
        "import_seal_key failed: Io",
        "import_seal_key failed: WrongPassphrase",
    ] {
        assert!(log.lines().any(|line| line.ends_with(end)), "{log}");
    }
    for content in [
        "-phrase-1",
        "Seal Name 2",
        "seal-2@",
        "key-folder-1",
        "key-file-1",
        "missing-1",
        "seal-key",
    ] {
        assert!(!log.contains(content), "{content} is in the log");
    }
}

#[test]
fn updater_is_there_with_a_key() {
    let app = TestApp::start_with_updater();
    let info = app.call("app_info", json!({})).unwrap();
    let in_place = cfg!(any(windows, target_os = "macos"));
    let expected = if in_place { "inPlace" } else { "notice" };
    assert_eq!(info["updates"], json!(expected));

    // It asks the address above, whatever the page says.
    let args = json!({ "endpoints": ["https://example.com"], "timeout": 1 });
    let error = r#"{"kind":"offline"}"#.to_owned();
    assert_eq!(app.call("check_for_update", args), Err(error));
    let state = app.call("get_update_state", json!({})).unwrap();
    let expected = json!({ "state": "failed", "error": { "kind": "offline" } });
    assert_eq!(state, expected);
}

#[test]
fn failed_save_is_an_error() {
    let app = TestApp::start();
    // A file where the folder should be.
    fs::write(&app.config_dir, "").unwrap();
    let result = app.call("set_auto_check", json!({ "enabled": false }));
    assert_eq!(result, Err("the settings can't be saved".to_owned()));
    let settings = app.call("get_settings", json!({})).unwrap();
    assert_eq!(settings, json!({ "autoCheck": true }));
}

#[test]
fn download_page_is_fixed() {
    let app = TestApp::start();
    // An address from the page is ignored.
    let args = json!({ "url": "https://example.com" });
    assert_eq!(app.call("open_download_page", args), Ok(Value::Null));
    assert_eq!(
        *app.opened.lock().unwrap(),
        ["https://github.com/occupysaas/signxline/releases/tag/desktop-stable"]
    );
}

#[test]
fn page_messages_are_logged() {
    let app = TestApp::start();
    app.call("page_ready", json!({})).unwrap();
    let text = json!({ "text": "logged by a test\nin one line" });
    app.call("page_error", text).unwrap();

    let log = fs::read_to_string(LOGS.join("signxline.log")).unwrap();
    let has = |level: &str, end: &str| {
        log.lines()
            .any(|line| line.contains(level) && line.ends_with(end))
    };
    assert!(has(" INFO ", "signxline 9.8.7 started"), "{log}");
    assert!(has(" INFO ", "page ready"), "{log}");
    let error = "page error: logged by a test in one line";
    assert!(has(" ERROR ", error), "{log}");
}

#[test]
fn other_window_is_refused() {
    let app = TestApp::start();
    let other = WebviewWindowBuilder::new(&app.app, "other", WebviewUrl::default())
        .build()
        .unwrap();
    for command in commands() {
        let error = call(&other, OWN_ADDRESS, &command, args(&command)).unwrap_err();
        let start = format!("{command} not allowed on window \"other\"");
        assert!(error.starts_with(&start), "{error}");
        let end = format!("permission: {}", permission(&command));
        assert!(error.ends_with(&end), "{error}");

        // The same call works in the app's window.
        app.assert_allowed(&command);
    }
}

#[test]
fn other_address_is_refused() {
    let app = TestApp::start();
    let window = app.window();
    for command in commands() {
        let address = "https://example.com/";
        let error = call(&window, address, &command, args(&command)).unwrap_err();
        let start = format!("{command} not allowed on window \"main\"");
        assert!(error.starts_with(&start), "{error}");
        assert!(error.contains("URL: https://example.com/"), "{error}");
        let end = format!("permission: {}", permission(&command));
        assert!(error.ends_with(&end), "{error}");

        // The same call works from the app's own address.
        app.assert_allowed(&command);
    }
}

#[test]
fn plugin_commands_are_refused() {
    let app = TestApp::start_with_updater();
    // The arguments are wrong, so that nothing happens when the call is allowed.
    for (command, name, permission, args) in [
        // Without their options, no dialog is even made.
        (
            "plugin:dialog|open",
            "dialog.open",
            "dialog:allow-open",
            json!({}),
        ),
        (
            "plugin:dialog|save",
            "dialog.save",
            "dialog:allow-save",
            json!({}),
        ),
        (
            "plugin:dialog|message",
            "dialog.message",
            "dialog:allow-message",
            json!({}),
        ),
        (
            "plugin:opener|open_url",
            "opener.open_url",
            "opener:allow-open-url",
            json!({}),
        ),
        (
            "plugin:event|listen",
            "event.listen",
            "core:event:allow-listen",
            json!({}),
        ),
        (
            "plugin:updater|check",
            "updater.check",
            "updater:allow-check",
            json!({ "timeout": "not a number" }),
        ),
        (
            "plugin:updater|download",
            "updater.download",
            "updater:allow-download",
            json!({}),
        ),
        (
            "plugin:updater|install",
            "updater.install",
            "updater:allow-install",
            json!({}),
        ),
        (
            "plugin:updater|download_and_install",
            "updater.download_and_install",
            "updater:allow-download-and-install",
            json!({}),
        ),
    ] {
        let error = app.call(command, args.clone()).unwrap_err();
        let start = format!("{name} not allowed. Permissions associated with this command: ");
        assert!(error.starts_with(&start), "{error}");
        assert!(error.contains(permission), "{error}");

        // With the permission, the same call gets as far as its arguments. So
        // the command is there, and only the permission was missing.
        let capability = CapabilityBuilder::new(format!("test-{name}"))
            .window("main")
            .permission(permission);
        app.app.add_capability(capability).unwrap();
        let error = app.call(command, args).unwrap_err();
        assert!(error.starts_with("invalid args"), "{error}");
    }
}

/// Without a key the plugin isn't registered at all. So even a permission, which
/// the page doesn't have, would give nothing.
#[test]
fn there_is_no_updater_without_a_key() {
    let app = TestApp::start();
    let args = json!({ "timeout": "not a number" });
    let error = app.call("plugin:updater|check", args.clone()).unwrap_err();
    assert!(error.starts_with("updater.check not allowed. "), "{error}");

    let capability = CapabilityBuilder::new("test-updater")
        .window("main")
        .permission("updater:allow-check");
    app.app.add_capability(capability).unwrap();
    let error = app.call("plugin:updater|check", args).unwrap_err();
    assert_eq!(error, "plugin updater not found");
}

#[test]
fn server_commands_keep_the_login_private_and_limit_ids() {
    let app = TestApp::start();
    let data = app.config_dir.parent().unwrap().join("data");
    fs::create_dir_all(&data).unwrap();
    let id = "fbc84300-17ba-42cb-b148-3c6e40134b25";
    let login = "fd31a6f5-b7b5-4f30-b910-c06244831c58";
    let record = json!({"id":login,"account":id,"server":"https://example.org","key":id,"account_name":"Account","name":"Person","email":"private","needs_login_on_restart":true});
    fs::write(data.join("connection.json"), record.to_string()).unwrap();
    let answer = app.call("connection", json!({})).unwrap();
    assert_eq!(answer["current"]["accountId"], id);
    assert!(!answer.to_string().contains(login));
    app.call("open_console", json!({"url":"https://other.org"}))
        .unwrap();
    assert_eq!(
        *app.opened.lock().unwrap(),
        ["https://example.org/console/"]
    );
    for command in [
        "envelope",
        "download",
        "check_send",
        "forget_send",
        "send_draft",
    ] {
        for bad in ["../other", id] {
            assert_eq!(
                app.call(command, json!({"id":bad})),
                Err(json!({"kind":"notAllowed"}).to_string())
            );
        }
    }
    let rows:Vec<_>=["sent","unknown","draft"].into_iter().map(|state|json!({"id":signxline_core::EnvelopeId::new(),"account":id,"server":"https://example.org","at":"2026-12-31T00:00:00Z","state":state})).collect();
    let path = data.join("sent.json");
    fs::write(&path, json!(rows).to_string()).unwrap();
    app.call("disconnect", json!({"forgetSent":true})).unwrap();
    let kept: Vec<Value> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0]["state"], "unknown");
    assert_eq!(kept[1]["state"], "draft");
}
