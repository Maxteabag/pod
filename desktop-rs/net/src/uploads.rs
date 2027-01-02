//! Uploads are private to the issuing Host. Redirects are disabled.
use clarp_core::endpoint::{normalize_base, resolve};
use clarp_core::tr;
use reqwest::header::HeaderMap;
use reqwest::{Client, Method, Response};
use serde::Deserialize;
use std::{path::Path, time::Duration};
use tokio::io::AsyncWriteExt;
use url::Url;

// i18n-screen: uploads

#[derive(Deserialize, Clone)]
pub struct Record {
    pub id: String,
    pub session: String,
    pub agent_name: String,
    pub filename: String,
    pub path: String,
    pub kind: String,
    pub size_bytes: u64,
}

#[derive(Deserialize, Default)]
pub struct Library {
    pub uploads: Vec<Record>,
    pub total: usize,
    pub total_bytes: u64,
}

pub struct Uploads {
    client: Client,
    base: Url,
}

fn resource(id: &str) -> Result<String, String> {
    if id.is_empty()
        || id.starts_with('.')
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
    {
        return Err(download_failed());
    }
    Ok(format!("/uploads/{id}"))
}

fn list_failed() -> String {
    // i18n: Uploads, the list of files did not arrive from the computer
    tr!("Uploads couldn’t be loaded.")
}

fn delete_failed() -> String {
    // i18n: Uploads, the computer did not delete the file
    tr!("The file couldn’t be deleted.")
}

fn download_failed() -> String {
    // i18n: Uploads, a file did not arrive from the computer or could not be saved
    tr!("The file couldn’t be downloaded.")
}

impl Uploads {
    pub fn new((base, token): (Url, String)) -> Result<Self, String> {
        let client = Client::builder()
            .user_agent(crate::USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(crate::api::auth_headers(&token, "*/*"))
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            client,
            base: normalize_base(base),
        })
    }

    async fn request(&self, method: Method, path: &str) -> Result<Response, ()> {
        let url = resolve(&self.base, path).ok_or(())?;
        let mut headers = HeaderMap::new();
        if method != Method::GET {
            crate::by_agent::mark(&mut headers);
        }
        let res = self
            .client
            .request(method, url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| eprintln!("Uploads: {path}: {}", e.without_url()))?;
        if !res.status().is_success() {
            eprintln!("Uploads: {path}: {}", res.status());
            return Err(());
        }
        Ok(res)
    }

    /// Load metadata only. Local filters cover every page and preserve the global totals.
    pub async fn list(&self) -> Result<Library, String> {
        let mut result = Library::default();
        loop {
            let route = format!("/uploads?limit=200&offset={}", result.uploads.len());
            let bytes = self
                .request(Method::GET, &route)
                .await
                .map_err(|()| list_failed())?
                .bytes()
                .await
                .map_err(|_| list_failed())?;
            let page: Library =
                serde_json::from_slice(&bytes).map_err(|_| list_failed())?;
            result.total = page.total;
            result.total_bytes = page.total_bytes;
            if page.uploads.is_empty() && result.uploads.len() < page.total {
                return Err(list_failed());
            }
            result.uploads.extend(page.uploads);
            if result.uploads.len() >= result.total {
                return Ok(result);
            }
        }
    }

    pub async fn delete(&self, id: &str) -> Result<(), String> {
        let bytes = self
            .request(Method::DELETE, &resource(id)?)
            .await
            .map_err(|()| delete_failed())?
            .bytes()
            .await
            .map_err(|_| delete_failed())?;
        let reply: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| delete_failed())?;
        if reply["ok"] != true || reply["id"] != id {
            return Err(delete_failed());
        }
        Ok(())
    }

    pub async fn download(&self, reference: &str, target: &Path) -> Result<Vec<u8>, String> {
        let route = if let Some(tail) = reference.strip_prefix("/upload-file/") {
            if tail.matches('/').count() != 1 {
                return Err(download_failed());
            }
            clarp_core::attachments::uploaded_file(&format!("/data/uploads/{tail}"))
                .ok_or_else(download_failed)?;
            reference.to_owned()
        } else {
            format!("{}/content", resource(reference)?)
        };
        let mut res = self.request(Method::GET, &route).await.map_err(|()| download_failed())?;
        let mut out = tokio::fs::File::create_new(target)
            .await
            .map_err(|_| download_failed())?;
        // The desktop opener checks the first 4 KiB for executable content.
        let mut prefix = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|_| download_failed())? {
            prefix.extend_from_slice(&chunk[..chunk.len().min(4096 - prefix.len())]);
            out.write_all(&chunk)
                .await
                .map_err(|_| download_failed())?;
        }
        out.flush().await.map_err(|_| download_failed())?;
        Ok(prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn authenticated_pages_and_delete() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/pod", listener.local_addr().unwrap());
        let host = tokio::spawn(async move {
            for (request, body) in [
                (
                    "GET /pod/uploads?limit=200&offset=0",
                    r#"{"uploads":[{"id":"abc","session":"a","agent_name":"A","filename":"a.pdf","path":"/a.pdf","kind":"document","size_bytes":4}],"total":1,"total_bytes":4}"#,
                ),
                (
                    "DELETE /pod/uploads/abc",
                    r#"{"ok":true,"id":"abc","freed_bytes":4}"#,
                ),
            ] {
                let (mut io, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                while !raw.ends_with(b"\r\n\r\n") {
                    raw.push(io.read_u8().await.unwrap());
                }
                let headers = String::from_utf8(raw).unwrap();
                assert!(headers.starts_with(request), "{headers}");
                assert!(
                    headers
                        .to_lowercase()
                        .contains("authorization: bearer test")
                );
                io.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            }
        });
        let api = Uploads::new((base.parse().unwrap(), "test".into())).unwrap();
        let library = api.list().await.unwrap();
        assert_eq!(library.total_bytes, 4);
        api.delete(&library.uploads[0].id).await.unwrap();
        assert!(api.delete("../abc").await.is_err());
        host.await.unwrap();
    }
}
