//! A webhook receiver on loopback.
#![allow(dead_code)] // Each test file uses a part of it.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, Response, StatusCode, header};
use axum::serve::ListenerExt;
use tokio::net::TcpListener;

#[derive(Clone, Debug)]
pub struct Got {
    pub uri: String,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

pub struct Receiver {
    addr: SocketAddr,
    got: Arc<Mutex<Vec<Got>>>,
    connections: Arc<AtomicUsize>,
    status: Arc<Mutex<StatusCode>>,
}

impl Receiver {
    /// One that answers everything with `status`.
    pub async fn start(status: StatusCode) -> Receiver {
        Receiver::redirecting(status, "").await
    }

    /// [`Receiver::start`] with a `Location`.
    pub async fn redirecting(status: StatusCode, location: &str) -> Receiver {
        let got = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let count = connections.clone();
        let listener = listener.tap_io(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
        });
        let status = Arc::new(Mutex::new(status));
        let answered = status.clone();
        let (log, location) = (got.clone(), location.to_owned());
        let app = Router::new().fallback(move |req: Request| async move {
            let (parts, body) = req.into_parts();
            let body = to_bytes(body, usize::MAX).await.unwrap().to_vec();
            log.lock().unwrap().push(Got {
                uri: parts.uri.to_string(),
                headers: parts.headers,
                body,
            });
            let mut answer = Response::builder().status(*answered.lock().unwrap());
            if !location.is_empty() {
                answer = answer.header(header::LOCATION, location);
            }
            answer.body(Body::empty()).unwrap()
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
        Receiver {
            addr,
            got,
            connections,
            status,
        }
    }

    /// Answers with `status` from now on.
    pub fn answer(&self, status: StatusCode) {
        *self.status.lock().unwrap() = status;
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn url(&self, rest: &str) -> String {
        format!("http://{}{rest}", self.addr)
    }

    pub fn requests(&self) -> Vec<Got> {
        self.got.lock().unwrap().clone()
    }

    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}
