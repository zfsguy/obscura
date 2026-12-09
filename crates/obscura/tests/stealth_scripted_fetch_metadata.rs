#![cfg(feature = "stealth")]
//! In stealth mode, scripted fetch() and XHR went out with the transport's
//! navigation profile: Sec-Fetch-Mode: navigate, Sec-Fetch-Dest: document,
//! Sec-Fetch-Site: none, an HTML Accept and no Referer, which no browser sends
//! for a script request. They must carry the metadata Chrome sends instead.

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
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let read = stream.read(&mut chunk).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                }
                let request = String::from_utf8_lossy(&request).to_string();
                let target = request.split_whitespace().nth(1).unwrap_or_default().to_string();
                let (content_type, body) = if target.starts_with("/api/") {
                    requests.lock().unwrap().push(request);
                    ("application/json", "{}")
                } else {
                    ("text/html", "<!doctype html><html><head><title>fixture</title></head><body></body></html>")
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.shutdown(std::net::Shutdown::Both);
            });
        }
    });
    format!("http://{}", addr)
}

fn header<'a>(request: &'a str, name: &str) -> Option<&'a str> {
    request.lines().filter_map(|line| line.split_once(':')).find_map(|(key, value)| {
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

#[tokio::test(flavor = "current_thread")]
async fn stealth_scripted_requests_carry_fetch_metadata() {
    std::env::set_var("OBSCURA_ALLOW_PRIVATE_NETWORK", "1");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let base = spawn_server(Arc::clone(&requests));

    let browser = Browser::builder().stealth(true).build().unwrap();
    let mut page = browser.new_page().await.unwrap();
    page.goto(&format!("{base}/page?q=1")).await.unwrap();
    page.evaluate(
        "Promise.all([ \
            fetch('/api/post', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' }), \
            new Promise(resolve => { const xhr = new XMLHttpRequest(); xhr.open('GET', '/api/xhr'); \
                xhr.onloadend = resolve; xhr.send(); }), \
            fetch('/api/accept', { headers: { Accept: 'application/json' } }), \
         ]).then(() => document.body.setAttribute('data-done', '1'));",
    );
    for _ in 0..40 {
        page.settle(250).await;
        if page.evaluate("document.body.getAttribute('data-done')") == serde_json::json!("1") {
            break;
        }
    }

    let requests = requests.lock().unwrap();
    let find = |path: &str| {
        requests.iter().find(|request| request.split_whitespace().nth(1) == Some(path))
            .unwrap_or_else(|| panic!("no request for {path}: {requests:?}")).clone()
    };
    for path in ["/api/post", "/api/xhr", "/api/accept"] {
        let request = find(path);
        assert_eq!(header(&request, "sec-fetch-site"), Some("same-origin"), "{request}");
        assert_eq!(header(&request, "sec-fetch-mode"), Some("cors"), "{request}");
        assert_eq!(header(&request, "sec-fetch-dest"), Some("empty"), "{request}");
        assert_eq!(header(&request, "referer"), Some(format!("{base}/page?q=1").as_str()), "{request}");
        assert_eq!(header(&request, "priority"), Some("u=1, i"), "{request}");
        assert_eq!(header(&request, "upgrade-insecure-requests"), None, "{request}");
        assert_eq!(header(&request, "sec-fetch-user"), None, "{request}");
    }
    assert_eq!(header(&find("/api/post"), "accept"), Some("*/*"));
    assert_eq!(header(&find("/api/xhr"), "accept"), Some("*/*"));
    assert_eq!(header(&find("/api/accept"), "accept"), Some("application/json"));
}
