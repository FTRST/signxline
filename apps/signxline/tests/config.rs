//! Configuration loading: defaults, then the YAML file, then the environment.

// `figment::Jail` closures return its large error type; that is its API.
#![allow(clippy::result_large_err)]

use figment::Jail;
use signxline::config::{
    ApiConfig, Config, ConnectConfig, ConvertConfig, EmailConfig, HostsConfig, Mode, RenderConfig,
    SigningConfig, TlsConfig, check_mail_config, check_render, check_serve_config, dev_http,
    email_config, load_config, signing_config,
};

const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

#[test]
fn env_overrides_nested() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            "store:\n  url: sqlite://from-file.db\nserver:\n  listen: 127.0.0.1:1234\n",
        )?;
        jail.set_env("SIGNXLINE_STORE__URL", "sqlite://from-env.db");
        // Not a config key: ignored, like the test suites' own variables.
        jail.set_env("SIGNXLINE_TEST_PG_URL", "postgres://x");
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        assert_eq!(cfg.store.url, "sqlite://from-env.db");
        assert_eq!(cfg.server.listen.port(), 1234);
        assert_eq!(cfg.server.metrics_listen.to_string(), "127.0.0.1:9090");
        Ok(())
    });
}

#[test]
fn defaults_without_a_file() {
    Jail::expect_with(|_| {
        let cfg = load_config(None).unwrap();
        assert_eq!(cfg.server.listen.to_string(), "127.0.0.1:8080");
        assert_eq!(cfg.store.url, "sqlite://signxline.db?mode=rwc");
        assert_eq!(cfg.log.level, "info");
        assert!(matches!(cfg.server.mode, signxline::config::Mode::Prod));
        assert_eq!(cfg.server.max_connections, 512);
        assert_eq!(cfg.server.idle_timeout_secs, 60);
        assert_eq!(cfg.server.request_body_timeout_secs, 60);
        assert_eq!(cfg.server.request_timeout_secs, 1800);
        Ok(())
    });
}

#[test]
fn unknown_top_level_key_errors() {
    Jail::expect_with(|jail| {
        jail.create_file("c.yaml", "stor:\n  url: sqlite://x.db\n")?;
        let err = load_config(Some("c.yaml".as_ref())).unwrap_err();
        assert!(err.to_string().contains("stor"), "{err}");
        Ok(())
    });
}

#[test]
fn both_master_key_sources_error() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            &format!("crypto:\n  master_key: {KEY}\n  master_key_file: k.txt\n"),
        )?;
        let err = load_config(Some("c.yaml".as_ref())).unwrap_err();
        assert!(err.to_string().contains("master_key"), "{err}");
        Ok(())
    });
}

#[test]
fn debug_redacts_secrets() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            &format!(
                "crypto:\n  master_key: {KEY}\nblobs:\n  kind: s3\n  bucket: b\n  region: r\n  \
                 access_key_id: AKID\n  secret_access_key: s3-hunter2\n  path_style: true\n"
            ),
        )?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        let shown = format!("{cfg:?}");
        assert!(
            !shown.contains(KEY) && !shown.contains("s3-hunter2"),
            "{shown}"
        );
        Ok(())
    });
}

#[test]
fn debug_hides_store_url_password() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            "store:\n  url: postgres://app:pg-hunter2@db.internal:5432/signxline?sslmode=require\n",
        )?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("pg-hunter2"), "{shown}");
        assert!(shown.contains("db.internal:5432/signxline"), "{shown}");
        // The URL itself is unchanged.
        assert!(cfg.store.url.contains("pg-hunter2"));
        Ok(())
    });
}

// ------------------------------------------------- what `serve` checks first

/// A configuration `serve` accepts: `dev` mode on the default loopback
/// listener, one OAuth and one REST host.
fn serving() -> Config {
    let mut c = Config::default();
    c.server.mode = Mode::Dev;
    c.hosts = HostsConfig {
        oauth: vec!["auth.example".to_owned()],
        rest: vec!["api.example".to_owned()],
    };
    c.signing = Some(signing("https://sign.example"));
    c
}

fn signing(url: &str) -> SigningConfig {
    SigningConfig::new(url.parse().unwrap())
}

fn names(hosts: &[&str]) -> Vec<String> {
    hosts.iter().map(|h| (*h).to_owned()).collect()
}

/// The message `check_serve_config` refuses `c` with.
fn refused(c: &Config) -> String {
    check_serve_config(c).expect_err("refused").to_string()
}

#[test]
fn serve_refuses_empty_hosts() {
    check_serve_config(&serving()).unwrap();

    let mut c = serving();
    c.hosts.oauth.clear();
    let err = refused(&c);
    assert!(err.contains("hosts.oauth"), "{err}");
    assert!(!err.contains("hosts.rest"), "{err}");

    let mut c = serving();
    c.hosts.rest.clear();
    let err = refused(&c);
    assert!(err.contains("hosts.rest"), "{err}");
    assert!(!err.contains("hosts.oauth"), "{err}");
}

#[test]
fn serve_refuses_duplicate_host() {
    let mut c = serving();
    c.hosts.oauth = names(&["Auth.Example", "other.example", "auth.example"]);
    let err = refused(&c);
    assert!(err.contains("hosts.oauth"), "{err}");
    assert!(err.contains("twice"), "{err}");

    let mut c = serving();
    c.hosts.rest = names(&["api.example", "API.EXAMPLE"]);
    let err = refused(&c);
    assert!(err.contains("hosts.rest"), "{err}");
    assert!(err.contains("twice"), "{err}");
}

#[test]
fn serve_refuses_host_with_port() {
    for bad in [
        "auth.example:8443",
        "auth.example:",
        "127.0.0.1:8080",
        "[::1]:8080",
        "https://auth.example",
        "auth.example/oauth",
        "auth.example?x=1",
        "auth.example#x",
        "user@auth.example",
        "::1",
        "2001:db8::1",
        "[auth.example]",
        "[::1",
        "",
        " auth.example",
        "auth example",
        "*.example.com",
        "b\u{fc}cher.example",
        "auth%2eexample",
        "[0:0:0:0:0:0:0:1]",
    ] {
        let mut c = serving();
        c.hosts.oauth = names(&[bad]);
        let err = refused(&c);
        assert!(err.contains("hosts.oauth"), "{bad:?}: {err}");
        let mut c = serving();
        c.hosts.rest = names(&["api.example", bad]);
        let err = refused(&c);
        assert!(err.contains("hosts.rest"), "{bad:?}: {err}");
    }
    let mut c = serving();
    c.hosts.oauth = names(&["[::1]", "127.0.0.1", "localhost", "auth.example"]);
    c.hosts.rest = names(&["[2001:db8::1]"]);
    check_serve_config(&c).unwrap();
}

#[test]
fn host_in_both_lists_accepted() {
    let mut c = serving();
    c.hosts.oauth = names(&["shared.example"]);
    c.hosts.rest = names(&["shared.example", "api.example"]);
    check_serve_config(&c).unwrap();
    c.hosts.rest = names(&["Shared.Example"]);
    check_serve_config(&c).unwrap();
}

/// A `server.tls` setting; `check_serve_config` does not read the files.
fn tls() -> Option<TlsConfig> {
    Some(TlsConfig {
        cert_file: "/nonexistent/tls.crt".into(),
        key_file: "/nonexistent/tls.key".into(),
    })
}

#[test]
fn serve_refuses_plain_http_in_prod() {
    let mut c = serving();
    c.server.mode = Mode::Prod;
    let err = refused(&c);
    assert!(err.contains("server.tls"), "{err}");
    assert!(err.contains("server.mode"), "{err}");
    assert!(err.contains("plain HTTP"), "{err}");
    // Not even on a loopback address.
    for listen in ["127.0.0.1:8080", "[::1]:8080", "0.0.0.0:8080"] {
        c.server.listen = listen.parse().unwrap();
        assert!(refused(&c).contains("server.tls"), "{listen}");
    }

    // With `server.tls`, prod is accepted on any address.
    c.server.tls = tls();
    c.email = Some(EmailConfig::dev());
    for listen in ["127.0.0.1:8443", "0.0.0.0:8443", "[::]:8443"] {
        c.server.listen = listen.parse().unwrap();
        check_serve_config(&c).unwrap();
    }
    // The host checks still come first.
    c.hosts.oauth.clear();
    assert!(refused(&c).contains("hosts.oauth"));
}

#[test]
fn serve_refuses_dev_http_off_loopback() {
    let mut c = serving();
    c.server.listen = "0.0.0.0:8080".parse().unwrap();
    let err = refused(&c);
    assert!(err.contains("server.listen"), "{err}");
    assert!(err.contains("loopback"), "{err}");
    c.server.listen = "[::]:8080".parse().unwrap();
    assert!(refused(&c).contains("server.listen"));

    for good in ["127.0.0.1:8080", "[::1]:8080"] {
        c.server.listen = good.parse().unwrap();
        check_serve_config(&c).unwrap();
    }

    // With `server.tls`, dev mode may listen off loopback.
    c.server.tls = tls();
    for listen in ["0.0.0.0:8443", "[::]:8443", "127.0.0.1:8443"] {
        c.server.listen = listen.parse().unwrap();
        check_serve_config(&c).unwrap();
    }
}

#[test]
fn serve_refuses_zero_connection_limits() {
    // Control: the defaults are accepted, with and without TLS.
    let mut c = serving();
    check_serve_config(&c).unwrap();
    c.server.tls = tls();
    check_serve_config(&c).unwrap();

    for with_tls in [false, true] {
        let mut c = serving();
        if with_tls {
            c.server.tls = tls();
        }
        c.server.max_connections = 0;
        let err = refused(&c);
        assert!(err.contains("server.max_connections"), "{err}");
        assert!(!err.contains("server.idle_timeout_secs"), "{err}");

        let mut c = serving();
        if with_tls {
            c.server.tls = tls();
        }
        c.server.idle_timeout_secs = 0;
        let err = refused(&c);
        assert!(err.contains("server.idle_timeout_secs"), "{err}");
        assert!(!err.contains("server.max_connections"), "{err}");

        for setting in [
            "server.request_body_timeout_secs",
            "server.request_timeout_secs",
        ] {
            let mut c = serving();
            if with_tls {
                c.server.tls = tls();
            }
            match setting {
                "server.request_body_timeout_secs" => c.server.request_body_timeout_secs = 0,
                _ => c.server.request_timeout_secs = 0,
            }
            let err = refused(&c);
            assert!(err.contains(setting), "{err}");
            assert!(err.contains("is 0"), "{err}");
        }
    }

    // 1 is enough for each.
    let mut c = serving();
    c.server.max_connections = 1;
    c.server.idle_timeout_secs = 1;
    c.server.request_body_timeout_secs = 1;
    c.server.request_timeout_secs = 1;
    check_serve_config(&c).unwrap();
}

#[test]
fn connection_limits_load() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            "server:\n  max_connections: 64\n  idle_timeout_secs: 15\n  \
             request_body_timeout_secs: 20\n  request_timeout_secs: 600\n",
        )?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        assert_eq!(cfg.server.max_connections, 64);
        assert_eq!(cfg.server.idle_timeout_secs, 15);
        assert_eq!(cfg.server.request_body_timeout_secs, 20);
        assert_eq!(cfg.server.request_timeout_secs, 600);
        Ok(())
    });
}

#[test]
fn dev_http_only_in_dev_without_tls() {
    let mut c = serving();
    assert!(dev_http(&c));
    c.server.tls = tls();
    assert!(!dev_http(&c));
    c.server.mode = Mode::Prod;
    assert!(!dev_http(&c));
    c.server.tls = None;
    assert!(!dev_http(&c));
}

#[test]
fn tls_settings_load() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            "server:\n  tls:\n    cert_file: /etc/x/tls.crt\n    key_file: /etc/x/tls.key\n",
        )?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        assert_eq!(
            cfg.server.tls,
            Some(TlsConfig {
                cert_file: "/etc/x/tls.crt".into(),
                key_file: "/etc/x/tls.key".into(),
            })
        );
        assert!(load_config(None).unwrap().server.tls.is_none());

        jail.create_file(
            "bad.yaml",
            "server:\n  tls:\n    cert_file: a\n    key_file: b\n    certificate: c\n",
        )?;
        let err = load_config(Some("bad.yaml".as_ref())).unwrap_err();
        assert!(err.to_string().contains("certificate"), "{err}");
        Ok(())
    });
}

#[test]
fn migrate_ignores_hosts() {
    Jail::expect_with(|jail| {
        // No `hosts` and no `limits`: every other command starts with it.
        jail.create_file("c.yaml", "store:\n  url: sqlite://x.db\n")?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        assert_eq!(cfg.hosts, HostsConfig::default());
        assert!(cfg.hosts.oauth.is_empty() && cfg.hosts.rest.is_empty());
        assert_eq!(cfg.limits.login_per_minute, 10);
        assert_eq!(cfg.limits.token_per_minute, 60);
        // `serve` alone refuses it.
        assert!(check_serve_config(&cfg).is_err());

        // From the file and the environment, stored lower-case.
        jail.create_file(
            "h.yaml",
            "hosts:\n  oauth: [from-file.example]\n  rest: [API.Example, Localhost]\n",
        )?;
        jail.set_env("SIGNXLINE_HOSTS__OAUTH", "[Auth.Example,LOCALHOST]");
        jail.set_env("SIGNXLINE_LIMITS__TOKEN_PER_MINUTE", "5");
        let cfg = load_config(Some("h.yaml".as_ref())).unwrap();
        assert_eq!(cfg.hosts.oauth, ["auth.example", "localhost"]);
        assert_eq!(cfg.hosts.rest, ["api.example", "localhost"]);
        assert_eq!(cfg.limits.token_per_minute, 5);
        assert_eq!(cfg.limits.login_per_minute, 10);
        Ok(())
    });
}

/// The ranges of `api` (Plan 1.3 spec §9.3): each refusal names its key and
/// the range; the edges of each range pass.
#[test]
fn api_limits_checked() {
    check_serve_config(&serving()).unwrap();
    let defaults = ApiConfig::default();
    assert_eq!(serving().api, defaults);

    let refusals: [(&str, ApiConfig); 9] = [
        // 1 GiB and one byte (a body is read into memory whole).
        (
            "api.envelope_max_bytes",
            ApiConfig {
                envelope_max_bytes: (1 << 30) + 1,
                ..defaults
            },
        ),
        (
            "api.document_max_bytes",
            ApiConfig {
                document_max_bytes: 0,
                ..defaults
            },
        ),
        (
            "api.document_max_bytes",
            ApiConfig {
                document_max_bytes: defaults.envelope_max_bytes + 1,
                ..defaults
            },
        ),
        (
            "api.default_expiry_days",
            ApiConfig {
                default_expiry_days: 3651,
                ..defaults
            },
        ),
        (
            "api.draft_retention_days",
            ApiConfig {
                draft_retention_days: 0,
                ..defaults
            },
        ),
        (
            "api.draft_retention_days",
            ApiConfig {
                draft_retention_days: 3651,
                ..defaults
            },
        ),
        (
            "api.send_budget_secs",
            ApiConfig {
                send_budget_secs: 0,
                ..defaults
            },
        ),
        (
            "api.send_budget_secs",
            ApiConfig {
                send_budget_secs: 121,
                ..defaults
            },
        ),
        // No envelope can hold a document then.
        (
            "api.document_max_bytes",
            ApiConfig {
                envelope_max_bytes: 0,
                ..defaults
            },
        ),
    ];
    for (key, api) in refusals {
        let mut c = serving();
        c.api = api;
        let err = refused(&c);
        assert!(err.contains(key), "{api:?}: {err}");
        assert!(
            err.contains("needs 0 to 3650")
                || err.contains("needs 1 to")
                || err.contains("needs at most 1073741824"),
            "{api:?}: {err}"
        );
    }

    for api in [
        ApiConfig {
            document_max_bytes: 1,
            draft_retention_days: 1,
            default_expiry_days: 0,
            send_budget_secs: 1,
            ..defaults
        },
        ApiConfig {
            document_max_bytes: defaults.envelope_max_bytes,
            draft_retention_days: 3650,
            default_expiry_days: 3650,
            send_budget_secs: 120,
            ..defaults
        },
        ApiConfig {
            envelope_max_bytes: 1 << 30,
            ..defaults
        },
    ] {
        let mut c = serving();
        c.api = api;
        check_serve_config(&c).unwrap();
    }
}

#[test]
fn api_section_loads() {
    Jail::expect_with(|jail| {
        // Without the section: the defaults.
        jail.create_file("none.yaml", "store:\n  url: sqlite://x.db\n")?;
        let cfg = load_config(Some("none.yaml".as_ref())).unwrap();
        assert_eq!(cfg.api, ApiConfig::default());

        jail.create_file(
            "c.yaml",
            "api:\n  document_max_bytes: 1000\n  draft_retention_days: 7\n",
        )?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        assert_eq!(cfg.api.document_max_bytes, 1000);
        assert_eq!(cfg.api.draft_retention_days, 7);
        assert_eq!(
            cfg.api.envelope_max_bytes,
            ApiConfig::default().envelope_max_bytes
        );

        jail.create_file("bad.yaml", "api:\n  document_max_byte: 1000\n")?;
        let err = load_config(Some("bad.yaml".as_ref())).unwrap_err();
        assert!(err.to_string().contains("document_max_byte"), "{err}");
        Ok(())
    });
}

/// Without a `render` section: the defaults of Plan 1.4b spec §10.4, which
/// `check_render` accepts. A section that sets one key keeps the others.
#[test]
fn render_defaults() {
    Jail::expect_with(|jail| {
        jail.create_file("none.yaml", "store:\n  url: sqlite://x.db\n")?;
        let cfg = load_config(Some("none.yaml".as_ref())).unwrap();
        let render = cfg.render;
        assert_eq!(render.send_workers, 2);
        assert_eq!(render.job_workers, 1);
        assert_eq!(render.image_workers, 2);
        assert_eq!(render.memory_mib, 2048);
        assert_eq!(render.prepare_cpu_secs, 20);
        assert_eq!(render.prepare_wall_secs, 30);
        assert_eq!(render.image_cpu_secs, 10);
        assert_eq!(render.image_wall_secs, 15);
        assert!(!render.allow_unenforced_memory_limit);
        assert_eq!(render, RenderConfig::default());
        check_render(&render).unwrap();

        jail.create_file("c.yaml", "render:\n  memory_mib: 4096\n")?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        assert_eq!(cfg.render.memory_mib, 4096);
        assert_eq!(
            cfg.render,
            RenderConfig {
                memory_mib: 4096,
                ..RenderConfig::default()
            }
        );
        Ok(())
    });
}

/// Each key of `render`: the low edge minus one and the high edge plus
/// one are refused, naming the key; both edges are accepted.
#[test]
fn render_ranges_checked() {
    type Set = fn(&mut RenderConfig, u64);
    let keys: [(&str, u64, u64, Set); 8] = [
        ("render.send_workers", 1, 64, |c, v| {
            c.send_workers = v as u32;
        }),
        ("render.job_workers", 1, 64, |c, v| {
            c.job_workers = v as u32;
        }),
        ("render.image_workers", 1, 64, |c, v| {
            c.image_workers = v as u32;
        }),
        ("render.memory_mib", 256, 65_536, |c, v| c.memory_mib = v),
        ("render.prepare_cpu_secs", 1, 600, |c, v| {
            c.prepare_cpu_secs = v;
        }),
        ("render.prepare_wall_secs", 1, 600, |c, v| {
            c.prepare_wall_secs = v;
        }),
        ("render.image_cpu_secs", 1, 600, |c, v| c.image_cpu_secs = v),
        ("render.image_wall_secs", 1, 600, |c, v| {
            c.image_wall_secs = v;
        }),
    ];
    let defaults = RenderConfig::default();
    check_render(&defaults).unwrap();
    for (key, low, high, set) in keys {
        for bad in [low - 1, high + 1] {
            let mut c = defaults;
            set(&mut c, bad);
            let err = check_render(&c).expect_err("out of range").to_string();
            assert!(err.contains(key), "{key} = {bad}: {err}");
            assert!(err.contains(&format!("{low} to {high}")), "{err}");
        }
        for good in [low, high] {
            let mut c = defaults;
            set(&mut c, good);
            check_render(&c).unwrap_or_else(|e| panic!("{key} = {good}: {e}"));
        }
    }
}

#[test]
fn render_unknown_key_errors() {
    Jail::expect_with(|jail| {
        jail.create_file("c.yaml", "render:\n  send_worker: 3\n")?;
        let err = load_config(Some("c.yaml".as_ref())).unwrap_err();
        assert!(err.to_string().contains("send_worker"), "{err}");
        Ok(())
    });
}

#[test]
fn unknown_key_in_hosts_errors() {
    Jail::expect_with(|jail| {
        jail.create_file("c.yaml", "hosts:\n  oath: [auth.example]\n")?;
        let err = load_config(Some("c.yaml".as_ref())).unwrap_err();
        assert!(err.to_string().contains("oath"), "{err}");
        Ok(())
    });
}

/// The ranges of `connect` (Plan 1.7 spec §9): each refusal names its key,
/// and the edges pass.
#[test]
fn connect_limits_checked() {
    fn set(c: &mut ConnectConfig, key: &str, value: u64) {
        match key {
            "max_payload_bytes" => c.max_payload_bytes = value,
            "timeout_secs" => c.timeout_secs = value,
            "workers" => c.workers = value.try_into().unwrap(),
            "retention_days" => c.retention_days = value.try_into().unwrap(),
            _ => unreachable!(),
        }
    }
    assert_eq!(serving().connect, ConnectConfig::default());
    for (key, min, max) in [
        ("max_payload_bytes", 65_536, 1 << 30),
        ("timeout_secs", 1, 120),
        ("workers", 1, 64),
        ("retention_days", 1, 3650),
    ] {
        for (value, fine) in [(min - 1, false), (min, true), (max, true), (max + 1, false)] {
            let mut c = serving();
            set(&mut c.connect, key, value);
            if fine {
                check_serve_config(&c).unwrap();
            } else {
                assert!(
                    refused(&c).contains(&format!("connect.{key}")),
                    "{key} {value}"
                );
            }
        }
    }
}

#[test]
fn connect_section_loads() {
    Jail::expect_with(|jail| {
        jail.create_file("c.yaml", "connect:\n  timeout_secs: 10\n")?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        let expected = ConnectConfig {
            timeout_secs: 10,
            ..ConnectConfig::default()
        };
        assert_eq!(cfg.connect, expected);
        Ok(())
    });
}

#[test]
fn completion_section_loads() {
    Jail::expect_with(|jail| {
        assert_eq!(load_config(None).unwrap().completion.font_dir, None);
        jail.create_file("c.yaml", "completion:\n  font_dir: /fonts\n")?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        assert_eq!(cfg.completion.font_dir, Some("/fonts".into()));
        Ok(())
    });
}

/// `convert`: each refusal names its key, never the URL, and the edges pass.
#[test]
fn convert_checked() {
    let with = |change: fn(&mut ConvertConfig)| {
        let mut c = serving();
        change(&mut c.convert);
        c
    };
    assert_eq!(serving().convert, ConvertConfig::default());
    for fine in [
        with(|c| c.gotenberg_url = Some("http://gotenberg:3000".to_owned())),
        with(|c| c.timeout_secs = 1),
        with(|c| c.timeout_secs = 120),
        with(|c| c.max_output_bytes = 1),
        with(|c| c.max_output_bytes = 1 << 30),
    ] {
        check_serve_config(&fine).unwrap();
    }
    for (key, bad) in [
        (
            "gotenberg_url",
            with(|c| c.gotenberg_url = Some(String::new())),
        ),
        (
            "gotenberg_url",
            with(|c| c.gotenberg_url = Some("http://ann:marker@gotenberg/".to_owned())),
        ),
        ("timeout_secs", with(|c| c.timeout_secs = 0)),
        ("timeout_secs", with(|c| c.timeout_secs = 121)),
        ("max_output_bytes", with(|c| c.max_output_bytes = 0)),
        (
            "max_output_bytes",
            with(|c| c.max_output_bytes = (1 << 30) + 1),
        ),
    ] {
        let error = refused(&bad);
        assert!(error.contains(&format!("convert.{key}")), "{error}");
        assert!(!error.contains("marker"), "{error}");
    }
}

#[test]
fn email_needs_a_driver_outside_dev_mode() {
    let mut c = serving();
    assert_eq!(c.email, None);
    // In dev mode the mails become files.
    let email = email_config(&c).unwrap();
    assert_eq!(email.driver, signxline_mail::Driver::Log);
    assert_eq!(email.dir, std::path::Path::new("./data/mail"));
    check_serve_config(&c).unwrap();

    c.server.mode = Mode::Prod;
    c.server.tls = tls();
    let err = refused(&c);
    assert!(err.contains("email.driver"), "{err}");
    assert_eq!(email_config(&c).unwrap_err().to_string(), err);
    // Chosen, `log` is fine there too.
    c.email = Some(EmailConfig::dev());
    check_serve_config(&c).unwrap();
}

#[test]
fn email_section_loads() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            "server:\n  mode: dev\nhosts:\n  oauth: [localhost]\n  rest: [localhost]\n\
             signing:\n  url: https://sign.example\n\
             email:\n  driver: smtp\n  from: signxline <sign@example.test>\n  \
             host: mail.example.test\n  tls: implicit\n  user: app\n",
        )?;
        jail.set_env("SIGNXLINE_EMAIL__PASSWORD", "mail-hunter2");
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        check_serve_config(&cfg).unwrap();
        let email = email_config(&cfg).unwrap();
        assert_eq!(email.tls, signxline_mail::Tls::Implicit);
        assert_eq!(email.password.unwrap().expose(), "mail-hunter2");
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("mail-hunter2"), "{shown}");

        // Plain SMTP leaves this machine only over TLS, in dev mode too.
        jail.set_env("SIGNXLINE_EMAIL__TLS", "none");
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        assert!(refused(&cfg).contains("email.tls"));
        jail.set_env("SIGNXLINE_EMAIL__HOST", "127.0.0.1");
        check_serve_config(&load_config(Some("c.yaml".as_ref())).unwrap()).unwrap();

        // Digits alone are read as a number, without their leading zero.
        jail.set_env("SIGNXLINE_EMAIL__PASSWORD", "08675309");
        let err = load_config(Some("c.yaml".as_ref()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("quotes") && !err.contains("8675309"), "{err}");
        jail.set_env("SIGNXLINE_EMAIL__PASSWORD", "\"08675309\"");
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        assert_eq!(cfg.email.unwrap().password.unwrap().expose(), "08675309");

        // No driver is chosen here, and it isn't guessed.
        jail.create_file("bad.yaml", "email:\n  from: sign@example.test\n")?;
        let err = load_config(Some("bad.yaml".as_ref())).unwrap_err();
        assert!(err.to_string().contains("driver"), "{err}");
        Ok(())
    });
}

#[test]
fn serve_needs_a_signing_url() {
    let mut c = serving();
    c.signing = None;
    // The worker too: it writes the links.
    let err = check_mail_config(&c).unwrap_err().to_string();
    assert!(err.contains("signing.url"), "{err}");
    assert_eq!(refused(&c), err);

    c.signing = Some(signing("http://localhost:8080"));
    check_serve_config(&c).unwrap();
    c.email = Some(EmailConfig::dev());
    c.server.mode = Mode::Prod;
    c.server.tls = tls();
    assert!(refused(&c).contains("signing.url needs https"));
    c.signing = Some(signing("https://sign.example"));
    check_serve_config(&c).unwrap();
}

#[test]
fn signing_section_loads() {
    Jail::expect_with(|jail| {
        jail.create_file("c.yaml", "signing:\n  url: https://sign.example:8443\n")?;
        let load = || load_config(Some("c.yaml".as_ref()));
        let cfg = load().unwrap();
        let signing = signing_config(&cfg).unwrap();
        assert_eq!((signing.link_days, signing.session_idle_minutes), (120, 20));
        assert_eq!(cfg.limits.access_code_per_minute, 10);
        jail.set_env("SIGNXLINE_SIGNING__LINK_DAYS", "0");
        let err = signing_config(&load().unwrap()).unwrap_err().to_string();
        assert!(err.contains("signing.link_days"), "{err}");
        jail.set_env("SIGNXLINE_SIGNING__URL", "sign.example");
        assert!(load().is_err());
        Ok(())
    });
}

#[test]
fn oidc_environment_and_redaction() {
    Jail::expect_with(|jail| {
        jail.set_env("SIGNXLINE_OIDC__NAME", "Example Login");
        jail.set_env("SIGNXLINE_OIDC__ISSUER", "https://id.test/");
        jail.set_env("SIGNXLINE_OIDC__CLIENT_ID", "example");
        jail.set_env("SIGNXLINE_OIDC__CLIENT_SECRET", "never-print-this");
        jail.set_env("SIGNXLINE_OIDC__CLIENT_AUTH", "post");
        jail.set_env("SIGNXLINE_OIDC__PASSWORD_LOGIN", "false");
        let cfg = load_config(None).unwrap();
        assert!(!format!("{cfg:?}").contains("never-print-this"));
        let c = cfg.oidc.unwrap();
        let url = "https://auth.test".parse().unwrap();
        let settings = c.check(false, Some(&url)).unwrap();
        assert!(!format!("{settings:?}").contains("never-print-this"));
        assert!(!settings.password_login());
        assert_eq!(c.issuer, "https://id.test/");
        Ok(())
    });
}

#[test]
fn sms_settings() {
    Jail::expect_with(|jail| {
        use signxline::config::sms_config;
        assert!(sms_config(&Config::default()).unwrap().is_none());
        jail.create_file(
            "sms.yaml",
            "server:\n  mode: dev\nsms:\n  driver: twilio\n  account_sid: ACtest\n  \
             from: \"+14155550100\"\n  calls: true\n",
        )?;
        let cfg = load_config(Some("sms.yaml".as_ref())).unwrap();
        assert!(
            check_mail_config(&cfg)
                .unwrap_err()
                .to_string()
                .contains("sms.auth_token")
        );
        jail.set_env("SIGNXLINE_SMS__AUTH_TOKEN", "private-token");
        let cfg = load_config(Some("sms.yaml".as_ref())).unwrap();
        assert!(sms_config(&cfg).unwrap().unwrap().calls());
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("private-token") && !shown.contains("415555"));
        jail.create_file("key", "private-token\n")?;
        jail.clear_env();
        jail.create_file(
            "adapter.yaml",
            "sms:\n  driver: http\n  url: https://example.org\n  secret_file: key\n",
        )?;
        let cfg = load_config(Some("adapter.yaml".as_ref())).unwrap();
        assert!(!sms_config(&cfg).unwrap().unwrap().calls());
        Ok(())
    });
}

#[test]
fn kms_sources_and_endpoints() {
    Jail::expect_with(|jail| {
        let vault = "vault: {url: https://vault.example, key: app, token_file: token}";
        let aws = "aws: {region: eu-central-1, key_id: example}";
        for (fields, name) in [
            ("wrapped_master_key_file: file", "crypto.kms"),
            (
                "wrapped_master_key_file: file, master_key: secret",
                "crypto.master_key",
            ),
            (
                "wrapped_master_key_file: file, master_key_file: plain",
                "crypto.master_key_file",
            ),
            ("kms: {}", "crypto.kms.vault"),
            (&format!("kms: {{{vault}, {aws}}}"), "crypto.kms.aws"),
            (
                &format!("kms: {{{}}}", vault.replace("https:", "http:")),
                "crypto.kms.vault.url",
            ),
            (
                "kms: {aws: {region: eu, key_id: app, endpoint: 'http://example.org'}}",
                "crypto.kms.aws.endpoint",
            ),
        ] {
            jail.create_file("c.yaml", &format!("crypto: {{{fields}}}"))?;
            let err = load_config(Some("c.yaml".as_ref()))
                .unwrap_err()
                .to_string();
            assert!(err.contains(name) && !err.contains("secret"), "{err}");
        }
        for fields in [
            format!("kms: {{{vault}}}"),
            format!("master_key: secret, kms: {{{aws}}}"),
            format!("wrapped_master_key_file: file, kms: {{{vault}}}"),
        ] {
            jail.create_file("c.yaml", &format!("crypto: {{{fields}}}"))?;
            load_config(Some("c.yaml".as_ref())).unwrap();
        }
        Ok(())
    });
}

#[test]
fn signup_loads() {
    Jail::expect_with(|jail| {
        assert!(!load_config(None).unwrap().signup.enabled);
        for quotas in ["{}", "{users: 0, envelopes_per_month: 20}"] {
            jail.create_file("signup.yaml",&format!("signup:\n  enabled: true\n  quotas: {quotas}\n  blocked_domains: [example.org]\n"))?;
            let signup = load_config(Some("signup.yaml".as_ref())).unwrap().signup;
            assert!(signup.enabled);
            assert_eq!(signup.per_day, 100);
            assert_eq!(signup.blocked_domains, ["example.org"]);
            let q = signup.quotas.unwrap();
            assert_eq!(q.users, (quotas != "{}").then_some(0));
            assert_eq!(q.envelopes_per_month, (quotas != "{}").then_some(20));
        }
        Ok(())
    });
}

#[test]
fn hosting_example() {
    Jail::expect_with(|jail| {
        let yaml = include_str!("../../../docs/hosting.md")
            .split_once("```yaml\n")
            .unwrap()
            .1
            .split_once("```")
            .unwrap()
            .0;
        jail.create_file("hosting.yaml", yaml)?;
        let config = load_config(Some("hosting.yaml".as_ref())).unwrap();
        signxline::config::check_mail_config(&config).unwrap();
        assert!(config.signup.enabled);
        Ok(())
    });
}

/// `console.access_retention_days` (365) and `limits.login_page_per_minute`
/// (60) load from the file and the environment; serve takes 1 to 3650 days.
#[test]
fn console_retention_and_page_limit_load() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            "console:\n  access_retention_days: 30\nlimits:\n  login_page_per_minute: 7\n",
        )?;
        let load = || load_config(Some("c.yaml".as_ref()));
        let cfg = load().unwrap();
        assert_eq!(cfg.console.access_retention_days, 30);
        assert_eq!(cfg.limits.login_page_per_minute, 7);
        jail.set_env("SIGNXLINE_CONSOLE__ACCESS_RETENTION_DAYS", "90");
        assert_eq!(load().unwrap().console.access_retention_days, 90);
        let defaults = Config::default();
        assert_eq!(defaults.console.access_retention_days, 365);
        assert_eq!(defaults.limits.login_page_per_minute, 60);
        Ok(())
    });
    for (days, ok) in [(0, false), (1, true), (3650, true), (3651, false)] {
        let mut c = serving();
        c.console.access_retention_days = days;
        match check_serve_config(&c) {
            Ok(_) => assert!(ok, "{days}"),
            Err(e) => {
                assert!(!ok, "{days}: {e}");
                let e = e.to_string();
                assert!(e.contains("console.access_retention_days"), "{e}");
                assert!(e.contains("needs 1 to 3650"), "{e}");
            }
        }
    }
}
