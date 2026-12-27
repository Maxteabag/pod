//! Browser handoff for desktop SSO. The surrounding timeout owns the
//! listener, so cancelling sign-in cannot leave a blocking accept running.
use clarp_core::tr;
use std::net::TcpListener;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

fn unreadable() -> String {
    // i18n: Organization sign-in, the browser's answer was not one the app can use
    tr!("The browser’s sign-in answer could not be read. Try again.")
}

fn parse(line: &str, expected: &str) -> Result<(String, String), String> {
    let mut parts = line.split_ascii_whitespace();
    let target = parts
        .next()
        .filter(|&method| method == "GET")
        .and_then(|_| parts.next())
        .filter(|path| path.starts_with("/callback?"))
        .ok_or_else(unreadable)?;
    let parsed = url::Url::parse(&format!("http://127.0.0.1{target}"))
        .map_err(|_| unreadable())?;
    let mut code = None;
    let mut state = None;
    for (key, value) in parsed.query_pairs() {
        match key.as_ref() {
            "code" if code.is_none() => code = Some(value.into_owned()),
            "state" if state.is_none() => state = Some(value.into_owned()),
            "code" | "state" => return Err(unreadable()),
            // i18n: Organization sign-in, the sign-in service refused; the value is its own error
            "error" => return Err(tr!("The sign-in service returned an error: {}", value)),
            _ => {}
        }
    }
    if expected.is_empty() || state.as_deref() != Some(expected) {
        // i18n: Organization sign-in, the browser answered for another sign-in than this one, so it was stopped
        return Err(tr!("The browser’s answer was for another sign-in, so this one was stopped. Try again."));
    }
    let code = code
        .filter(|s| !s.is_empty())
        .ok_or_else(unreadable)?;
    Ok((code, expected.to_owned()))
}

/// Waits for the browser's answer. A browser may open a connection it does not
/// use yet, or ask for an icon first, so every connection is read on its own.
pub(super) async fn receive(
    listener: TcpListener,
    expected: &str,
) -> Result<(String, String), String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let listener = tokio::net::TcpListener::from_std(listener).map_err(|e| e.to_string())?;
    let mut reading = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted.map_err(|e| e.to_string())?;
                let expected = expected.to_owned();
                reading.spawn(async move { answer(stream, &expected).await });
            }
            Some(done) = reading.join_next() => {
                if let Ok(Some(result)) = done {
                    return result;
                }
            }
        }
    }
}

/// `None` when the connection was not the answer to the sign-in.
async fn answer(
    mut stream: tokio::net::TcpStream,
    expected: &str,
) -> Option<Result<(String, String), String>> {
    let mut line = String::new();
    // A browser request can span packets, particularly with long Entra codes.
    BufReader::new((&mut stream).take(65536))
        .read_line(&mut line)
        .await
        .ok()?;
    if !line.starts_with("GET /callback?") {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return None;
    }
    let result = if line.ends_with('\n') {
        parse(&line, expected)
    } else {
        Err(unreadable())
    };
    let (status, body) = if result.is_ok() {
        (
            "200 OK",
            // i18n: the page the browser shows after signing in to an organization
            tr!("Return to Pod Desktop to finish signing in. You can close this tab."),
        )
    } else {
        (
            "400 Bad Request",
            // i18n: the page the browser shows when signing in to an organization failed
            tr!("Sign-in was not completed. Return to Pod Desktop."),
        )
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_is_bound_to_the_pending_sign_in() {
        for line in [
            "GET /callback?code=x&state=other HTTP/1.1",
            "GET /callback?code=x&state=s&state=s HTTP/1.1",
            "GET /other?code=x&state=s HTTP/1.1",
            "GET /callback?error=denied&state=s HTTP/1.1",
            "GET /callback?state=s HTTP/1.1",
        ] {
            assert!(parse(line, "s").is_err());
        }
    }

    #[tokio::test]
    async fn browser_redirect_can_span_multiple_packets() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let receive = tokio::spawn(receive(listener, "s"));
        let mut browser = tokio::net::TcpStream::connect(addr).await.unwrap();
        let code = "a".repeat(5000);
        browser
            .write_all(format!("GET /callback?code={code}").as_bytes())
            .await
            .unwrap();
        browser
            .write_all(b"%2B%26&state=s HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        browser.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"));
        assert!(!reply.contains(&code));
        assert_eq!(
            receive.await.unwrap().unwrap(),
            (format!("{code}+&"), "s".into())
        );
    }

    #[tokio::test]
    async fn a_cancelled_sign_in_stops_listening() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let waiting = tokio::spawn(async move { receive(listener, "s").await });
        tokio::task::yield_now().await;
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        assert!(tokio::net::TcpStream::connect(addr).await.is_err(), "a late browser finds nobody");
    }

    #[tokio::test]
    async fn an_idle_connection_and_an_icon_do_not_hold_up_the_answer() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let receive = tokio::spawn(async move { receive(listener, "s").await });
        let _idle = tokio::net::TcpStream::connect(addr).await.unwrap();
        for request in ["GET /favicon.ico HTTP/1.1\r\n\r\n", "GET /callback?code=c&state=s HTTP/1.1\r\n\r\n"] {
            let mut browser = tokio::net::TcpStream::connect(addr).await.unwrap();
            browser.write_all(request.as_bytes()).await.unwrap();
            let _ = browser.read_to_string(&mut String::new()).await;
        }
        let answer = tokio::time::timeout(std::time::Duration::from_secs(5), receive).await;
        assert_eq!(answer.unwrap().unwrap().unwrap(), ("c".into(), "s".into()));
    }
}
