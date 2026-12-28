//! SPEC-022 AC8 (FR-9): the guard of the addresses, and a real hidden browser on a local page.
use super::*;
use crate::files::history::History;
use mcp_terminal_core::{Workspace, paths};
use std::{fs, path::PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct Stand {
    base: String,
    folder: String,
    files: Arc<Files>,
}

impl Stand {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("mcp-wb-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for dir in ["proj", "outside", "home", "hist"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        let base = crate::worker_files::real(base.to_str().unwrap()).unwrap();
        let history = History::open(PathBuf::from(paths::join(&base, "hist"))).unwrap();
        let files = Files::new(
            Workspace::new(&base, "", &[]),
            paths::join(&base, "home"),
            "",
            "",
            "",
            1 << 20,
        )
        .with_history(history);
        Self {
            folder: paths::join(&base, "proj"),
            base,
            files: Arc::new(files),
        }
    }
    /// A page on disk and its `file:` address.
    fn page(&self, dir: &str, name: &str, title: &str, text: &str) -> String {
        let path = PathBuf::from(paths::join(&paths::join(&self.base, dir), name));
        fs::write(
            &path,
            format!("<html><head><title>{title}</title></head><body>{text}</body></html>"),
        )
        .unwrap();
        Url::from_file_path(&path).unwrap().to_string()
    }
}

/// A page served on a free local port; the port.
async fn serve(body: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request).await;
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    port
}

#[test]
fn only_localhost_loopback_and_files_inside_the_folder_are_allowed() {
    let stand = Stand::new("guard");
    let inside = stand.page("proj", "in.html", "in", "in");
    let outside = stand.page("outside", "out.html", "out", "out");
    for url in [
        "http://localhost:3000/a",
        "http://127.0.0.1:8080",
        "HTTP://LOCALHOST/",
        "  http://localhost/x  ",
        inside.as_str(),
    ] {
        assert_eq!(allowed(url, &stand.folder), Ok(()), "{url}");
    }
    for url in [
        "https://example.com",
        "http://example.com",
        "https://localhost",
        "http://localhost.evil.com/",
        "http://127.0.0.1.evil.com/",
        "http://localhost@evil.com/",
        "http://user:pw@localhost/",
        "http://[::1]/",
        "http://192.168.0.1/",
        "http://0.0.0.0/",
        "javascript:alert(1)",
        "data:text/html,x",
        "about:blank",
        "ftp://localhost/",
        "ws://localhost/",
        "file:///C:/Windows/win.ini",
        "file://server/share/x.html",
        "localhost:3000",
        "not a url",
        "",
        outside.as_str(),
    ] {
        let refused = allowed(url, &stand.folder).unwrap_err();
        assert!(refused.starts_with("URL_DENIED"), "{url}: {refused}");
    }
}

#[test]
fn without_the_permission_there_is_no_browser() {
    let stand = Stand::new("grant");
    assert!(WorkerBrowser::new(stand.files.clone(), &stand.folder, "worker:1:7", false).is_none());
    let browser =
        WorkerBrowser::new(stand.files.clone(), &stand.folder, "worker:1:7", true).unwrap();
    let names: Vec<String> = browser
        .tools()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        names,
        [
            "browser_open",
            "browser_navigate",
            "browser_get_content",
            "browser_close"
        ]
    );
    assert!(!WorkerBrowser::owns("browser_evaluate") && !WorkerBrowser::owns("terminal_execute"));
}

/// AC8 on a real browser; with none on the machine it says so and does not pretend.
#[tokio::test]
async fn a_worker_reads_a_local_page_and_an_outside_address_is_refused_before_the_browser_is_touched()
 {
    if crate::browser::launch::executable(false).is_err()
        && crate::browser::launch::executable(true).is_err()
    {
        eprintln!("BLOCKED: no browser on this machine, AC8 is not checked here");
        return;
    }
    let stand = Stand::new("real");
    let port =
        serve("<html><head><title>Local-77</title></head><body>marker-text-91</body></html>").await;
    let inside = stand.page("proj", "in.html", "File-In", "file-marker-12");
    let outside = stand.page("outside", "out.html", "File-Out", "secret-marker-55");
    let browser =
        WorkerBrowser::new(stand.files.clone(), &stand.folder, "worker:1:7", true).unwrap();

    for url in [
        "https://example.com/",
        "http://example.com/",
        outside.as_str(),
    ] {
        let refused = browser
            .call(OPEN, &json!({ "url": url }))
            .await
            .unwrap_err();
        assert!(refused.starts_with("URL_DENIED"), "{url}: {refused}");
    }
    browser
        .call(OPEN, &json!({ "url": format!("http://127.0.0.1:{port}/") }))
        .await
        .expect("a local page opens");
    let text = browser
        .call(GET_CONTENT, &json!({}))
        .await
        .expect("its text");
    assert!(text.contains("marker-text-91"), "{text}");
    // Going on to an outside address is refused and the page stays.
    let refused = browser
        .call(NAVIGATE, &json!({ "url": "http://example.com/" }))
        .await
        .unwrap_err();
    assert!(refused.starts_with("URL_DENIED"), "{refused}");
    let again = browser
        .call(GET_CONTENT, &json!({}))
        .await
        .expect("still there");
    assert!(again.contains("marker-text-91"), "{again}");
    // A file of its folder opens, one outside does not.
    browser
        .call(NAVIGATE, &json!({ "url": inside }))
        .await
        .expect("a file inside");
    let text = browser.call(GET_CONTENT, &json!({})).await.unwrap();
    assert!(
        text.contains("file-marker-12") && !text.contains("secret-marker-55"),
        "{text}"
    );
    // A local page that sends the browser to an address that is not allowed: the worker is told so,
    // at the opening or at the reading, and gets none of its text.
    let hop = serve("<html><head><meta http-equiv='refresh' content='0;url=http://example.invalid/'></head><body>hop-text-33</body></html>").await;
    let sent = match browser
        .call(OPEN, &json!({ "url": format!("http://localhost:{hop}/") }))
        .await
    {
        Err(refused) => refused,
        Ok(_) => {
            tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
            match browser.call(GET_CONTENT, &json!({})).await {
                Err(refused) => refused,
                Ok(text) => panic!("the text of a page that left was given: {text}"),
            }
        }
    };
    assert!(
        sent.starts_with("URL_DENIED") && !sent.contains("hop-text-33"),
        "{sent}"
    );
    // A tool that is not of the worker is not run.
    let unknown = browser
        .call("browser_evaluate", &json!({ "expression": "1" }))
        .await
        .unwrap_err();
    assert!(unknown.starts_with("UNKNOWN_TOOL"), "{unknown}");
    browser.call(CLOSE, &json!({})).await.expect("closes");
    crate::browser::shutdown().await;
}
