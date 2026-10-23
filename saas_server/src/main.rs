use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

#[derive(Default)]
struct ServerState {
    backups: Vec<Value>,
    hashes: HashMap<String, String>,
}

fn timestamp_str() -> String {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs().to_string(),
        Err(_) => "0".to_string(),
    }
}

fn storage_dir() -> PathBuf {
    PathBuf::from("../dashboard/storage")
}

fn backups_file() -> PathBuf {
    storage_dir().join("backups.json")
}

fn hashes_file() -> PathBuf {
    storage_dir().join("hashes.json")
}

fn load_state() -> ServerState {
    let mut state = ServerState::default();
    let _ = fs::create_dir_all(storage_dir());

    if let Ok(raw) = fs::read_to_string(backups_file()) {
        if let Ok(value) = serde_json::from_str::<Value>(&raw) {
            if let Some(arr) = value.as_array() {
                state.backups = arr.clone();
            }
        }
    }

    if let Ok(raw) = fs::read_to_string(hashes_file()) {
        if let Ok(value) = serde_json::from_str::<HashMap<String, String>>(&raw) {
            state.hashes = value;
        }
    }

    state
}

fn persist_state(state: &ServerState) {
    let _ = fs::create_dir_all(storage_dir());
    let _ = fs::write(backups_file(), serde_json::to_string_pretty(&state.backups).unwrap_or_else(|_| "[]".to_string()));
    let _ = fs::write(hashes_file(), serde_json::to_string_pretty(&state.hashes).unwrap_or_else(|_| "{}".to_string()));
}

fn send_json_response<W: Write>(stream: &mut W, status: &str, payload: &Value) {
    let body = payload.to_string();
    let response = format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn extract_query_param(path: &str, key: &str) -> Option<String> {
    let query = path.split('?').nth(1)?;
    for pair in query.split('&') {
        let mut kv = pair.splitn(2, '=');
        let k = kv.next().unwrap_or("");
        let v = kv.next().unwrap_or("");
        if k == key {
            return Some(v.replace("%20", " "));
        }
    }
    None
}

fn main() {
    let state = Arc::new(Mutex::new(load_state()));
    let listener = TcpListener::bind("127.0.0.1:8080").expect("Failed to bind port 8080");
    println!("SaaS/backend listening on http://localhost:8080");

    for stream in listener.incoming() {
        let state = state.clone();
        std::thread::spawn(move || {
            if let Ok(mut stream) = stream {
                let mut buf = [0; 16384];
                if let Ok(n) = stream.read(&mut buf) {
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let request_line = req.lines().next().unwrap_or("");
                    let path = request_line.split_whitespace().nth(1).unwrap_or("/");
                    let body = req.split("\r\n\r\n").nth(1).unwrap_or("");

                    if request_line.starts_with("OPTIONS") {
                        send_json_response(&mut stream, "204 No Content", &json!({}));
                        return;
                    }

                    if request_line.contains("GET /health") {
                        send_json_response(&mut stream, "200 OK", &json!({"status":"ok","service":"backend"}));
                    } else if request_line.contains("GET /check-update") {
                        send_json_response(
                            &mut stream,
                            "200 OK",
                            &json!({"available":false,"download_url":"","version":"","sha256":""}),
                        );
                    } else if request_line.contains("GET /api/backups") {
                        let st = state.lock().unwrap();
                        send_json_response(&mut stream, "200 OK", &json!({"backups": st.backups}));
                    } else if request_line.contains("POST /api/backups") {
                        let mut entry = serde_json::from_str::<Value>(body).unwrap_or_else(|_| json!({"raw": body}));
                        if let Some(obj) = entry.as_object_mut() {
                            obj.insert("stored_at".to_string(), json!(timestamp_str()));
                        }

                        let mut st = state.lock().unwrap();
                        st.backups.push(entry);
                        persist_state(&st);
                        send_json_response(&mut stream, "200 OK", &json!({"status":"ok","stored":true}));
                    } else if request_line.contains("GET /api/hash") {
                        let package = extract_query_param(path, "package").unwrap_or_default();
                        let version = extract_query_param(path, "version").unwrap_or_default();
                        let key = format!("{}@{}", package, version);
                        let st = state.lock().unwrap();
                        let value = st.hashes.get(&key).cloned();
                        send_json_response(
                            &mut stream,
                            "200 OK",
                            &json!({"package":package,"version":version,"sha256":value}),
                        );
                    } else if request_line.contains("POST /api/hash") {
                        let payload = serde_json::from_str::<Value>(body).unwrap_or_else(|_| json!({}));
                        let package = payload.get("package").and_then(|v| v.as_str()).unwrap_or("");
                        let version = payload.get("version").and_then(|v| v.as_str()).unwrap_or("");
                        let sha256 = payload.get("sha256").and_then(|v| v.as_str()).unwrap_or("");

                        if package.is_empty() || version.is_empty() || sha256.is_empty() {
                            send_json_response(&mut stream, "400 Bad Request", &json!({"status":"error","message":"package, version and sha256 are required"}));
                        } else {
                            let key = format!("{}@{}", package, version);
                            let mut st = state.lock().unwrap();
                            st.hashes.insert(key, sha256.to_string());
                            persist_state(&st);
                            send_json_response(&mut stream, "200 OK", &json!({"status":"ok"}));
                        }
                    } else {
                        send_json_response(&mut stream, "404 Not Found", &json!({"error":"not found"}));
                    }
                }
            }
        });
    }
}
