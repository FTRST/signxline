//! Proxy variables are ignored: a proxy would look the name up itself, past
//! the guard. A file of its own, since it changes the process's environment.

mod receiver;

use axum::http::StatusCode;
use receiver::Receiver;
use signxline_connect::{Attempt, Client, ConnectConfig};

#[test]
fn proxy_variables_are_ignored() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (proxy, target) = runtime.block_on(async {
        let ok = StatusCode::OK;
        (Receiver::start(ok).await, Receiver::start(ok).await)
    });
    for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        // SAFETY: the only test of this process, and the runtime's threads
        // read no variable meanwhile.
        unsafe { std::env::set_var(name, proxy.url("")) };
    }
    let config = ConnectConfig {
        allow_private_targets: true,
        ..ConnectConfig::default()
    };
    let client = Client::new(&config).unwrap();
    let sent = runtime.block_on(client.post(&target.url("/"), vec![], &[]));
    assert_eq!(sent, Attempt::Delivered(200));
    assert_eq!((proxy.connections(), target.connections()), (0, 1));
}
