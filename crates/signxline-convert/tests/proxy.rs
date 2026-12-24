//! Proxy variables are ignored: documents go to the sidecar and nowhere else.
//! A file of its own, since it changes the process's environment.

use std::io::ErrorKind;
use std::net::TcpListener;

use axum::Router;
use signxline_convert::{ConvertConfig, ConvertInput, Converter, Gotenberg};

#[test]
fn proxy_variables_are_ignored() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let sidecar = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(|| async { "%PDF-1.7" });
        tokio::spawn(async move { axum::serve(listener, app).await });
        url
    });
    let url = format!("http://{}", proxy.local_addr().unwrap());
    for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        // SAFETY: the only test of this process, and the runtime's threads
        // read no variable meanwhile.
        unsafe { std::env::set_var(name, &url) };
    }
    let config = ConvertConfig {
        timeout_secs: 5,
        ..ConvertConfig::default()
    };
    let client = Gotenberg::new(sidecar, &config).unwrap();
    let input = ConvertInput {
        file_extension: "txt".to_owned(),
        bytes: "text".into(),
    };
    let pdf = runtime.block_on(client.convert(&input, u64::MAX));
    assert_eq!(pdf.unwrap(), "%PDF-1.7");
    assert_eq!(proxy.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}
