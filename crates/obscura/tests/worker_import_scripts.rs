//! Issue #827: a worker that loads its libraries with importScripts() failed on
//! the first imported global. Relative targets resolve against the worker
//! script's URL, not the document's, and so do the targets an imported script
//! names in turn.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use obscura::Browser;

fn spawn_server(requests: Arc<Mutex<Vec<String>>>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(mut stream) = incoming else {
                continue;
            };
            let requests = Arc::clone(&requests);
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]);
                let target = request.split_whitespace().nth(1).unwrap_or_default().to_string();
                requests.lock().unwrap().push(target.clone());
                let (status, content_type, body) = match target.as_str() {
                    "/workers/worker.js" => ("200 OK", "text/javascript",
                        "importScripts('lib/a.js'); postMessage([self.fromA, self.fromB]);"),
                    "/workers/lib/a.js" => ("200 OK", "text/javascript",
                        "self.fromA = 'a'; importScripts('lib/b.js');"),
                    "/workers/lib/b.js" => ("200 OK", "text/javascript", "self.fromB = 'b';"),
                    "/page" => ("200 OK", "text/html",
                        "<!doctype html><html><head><title>fixture</title></head><body></body></html>"),
                    _ => ("404 Not Found", "text/plain", "missing"),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.shutdown(std::net::Shutdown::Both);
            });
        }
    });
    format!("http://{}", addr)
}

#[tokio::test(flavor = "current_thread")]
async fn worker_import_scripts_resolves_targets_against_the_worker_url() {
    std::env::set_var("OBSCURA_ALLOW_PRIVATE_NETWORK", "1");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let base = spawn_server(Arc::clone(&requests));

    let browser = Browser::new().unwrap();
    let mut page = browser.new_page().await.unwrap();
    page.goto(&format!("{base}/page")).await.unwrap();
    page.evaluate(
        "const worker = new Worker('workers/worker.js'); \
         worker.onmessage = event => document.body.setAttribute('data-result', JSON.stringify(event.data));",
    );

    for _ in 0..40 {
        page.settle(250).await;
        if !page.evaluate("document.body.getAttribute('data-result')").is_null() {
            break;
        }
    }
    assert_eq!(
        page.evaluate("document.body.getAttribute('data-result')"),
        serde_json::json!(r#"["a","b"]"#),
    );
    let requests = requests.lock().unwrap();
    assert!(requests.iter().any(|path| path == "/workers/lib/b.js"), "{requests:?}");
    assert!(!requests.iter().any(|path| path.starts_with("/lib/")), "{requests:?}");
}
