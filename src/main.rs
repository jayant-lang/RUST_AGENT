use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use std::collections::{HashMap, VecDeque};
use serde_json::{json, Value};

#[derive(Clone, Debug)]
struct LogEntry {
    timestamp: String,
    command: String,
    output: String,
}

#[derive(Clone, Debug)]
struct PackageInfo {
    name: String,
    version: String,
    candidate_version: Option<String>,
    update_available: bool,
    status: String,
}

#[derive(Clone, Debug)]
struct AgentConfig {
    backend_url: String,
}

struct AgentState {
    logs: VecDeque<LogEntry>,
    history: VecDeque<String>,
    packages: Vec<PackageInfo>,
    config: AgentConfig,
}

impl AgentState {
    fn new() -> Self {
        AgentState {
            logs: VecDeque::new(),
            history: VecDeque::new(),
            packages: Vec::new(),
            config: AgentConfig {
                backend_url: "http://127.0.0.1:8080".to_string(),
            },
        }
    }

    fn add_log(&mut self, command: &str, output: &str) {
        let timestamp = timestamp_str();
        let entry = LogEntry {
            timestamp: timestamp.clone(),
            command: command.to_string(),
            output: output.to_string(),
        };
        self.logs.push_back(entry);
        if self.logs.len() > 100 {
            self.logs.pop_front();
        }
        let hist_entry = format!("[{}] {}", timestamp, command);
        self.history.push_back(hist_entry);
        if self.history.len() > 100 {
            self.history.pop_front();
        }
    }
}

fn timestamp_str() -> String {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => {
            let secs = d.as_secs();
            let hours = (secs % 86400) / 3600;
            let mins = (secs % 3600) / 60;
            let s = secs % 60;
            format!("{:02}:{:02}:{:02}", hours, mins, s)
        }
        Err(_) => "00:00:00".to_string(),
    }
}

fn shell_escape_single(input: &str) -> String {
    input.replace('"', "\\\"")
}

fn run_command(cmd: &str) -> String {
    match Command::new("sh").arg("-c").arg(cmd).output() {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            if stderr.is_empty() {
                stdout.trim().to_string()
            } else if stdout.is_empty() {
                stderr.trim().to_string()
            } else {
                format!("{}\n{}", stdout.trim(), stderr.trim())
            }
        }
        Err(e) => format!("Error: {}", e),
    }
}

fn parse_http_url(url: &str) -> Option<(String, u16, String)> {
    let without_scheme = url.strip_prefix("http://")?;
    let mut parts = without_scheme.splitn(2, '/');
    let host_port = parts.next()?;
    let path = format!("/{}", parts.next().unwrap_or(""));
    let mut hp = host_port.splitn(2, ':');
    let host = hp.next()?.to_string();
    let port = hp
        .next()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(80);
    Some((host, port, if path == "/" { "".to_string() } else { path }))
}

fn http_request(method: &str, base_url: &str, path: &str, body: Option<&str>) -> Result<String, String> {
    let (host, port, base_path) = parse_http_url(base_url)
        .ok_or_else(|| "backend_url must be http://host:port".to_string())?;
    let full_path = format!("{}{}", base_path, path);
    let mut stream = TcpStream::connect((host.as_str(), port))
        .map_err(|e| format!("connect failed: {}", e))?;

    let payload = body.unwrap_or("");
    let request = if method == "POST" {
        format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            full_path,
            host,
            payload.len(),
            payload
        )
    } else {
        format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            full_path, host
        )
    };

    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("write failed: {}", e))?;

    let mut resp = String::new();
    stream
        .read_to_string(&mut resp)
        .map_err(|e| format!("read failed: {}", e))?;

    Ok(resp
        .split("\r\n\r\n")
        .nth(1)
        .unwrap_or("")
        .to_string())
}

fn get_upgradable_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let output = run_command("apt list --upgradable 2>/dev/null");
    for line in output.lines() {
        if !line.contains("[upgradable from:") {
            continue;
        }
        let mut parts = line.split_whitespace();
        let pkg_repo = parts.next().unwrap_or("");
        let candidate = parts.next().unwrap_or("");
        let name = pkg_repo.split('/').next().unwrap_or("").trim();
        if !name.is_empty() && !candidate.is_empty() {
            map.insert(name.to_string(), candidate.to_string());
        }
    }
    map
}

fn scan_packages_linux() -> Vec<PackageInfo> {
    let mut out = Vec::new();
    let upgradable = get_upgradable_map();
    let raw = run_command("dpkg-query -W -f='${binary:Package}\t${Version}\n' 2>/dev/null");

    for line in raw.lines() {
        let mut parts = line.split('\t');
        let name = parts.next().unwrap_or("").trim();
        let version = parts.next().unwrap_or("").trim();
        if name.is_empty() || version.is_empty() {
            continue;
        }
        let candidate = upgradable.get(name).cloned();
        let update_available = candidate.is_some();
        out.push(PackageInfo {
            name: name.to_string(),
            version: version.to_string(),
            candidate_version: candidate,
            update_available,
            status: if update_available {
                "update-available".to_string()
            } else {
                "up-to-date".to_string()
            },
        });
    }

    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn package_manifest_sha256(package: &str) -> String {
    let safe = shell_escape_single(package);
    run_command(&format!(
        "dpkg -L \"{}\" 2>/dev/null | while read -r f; do [ -f \"$f\" ] && sha256sum \"$f\"; done | sort | sha256sum | awk '{{print $1}}'",
        safe
    ))
    .trim()
    .to_string()
}

fn get_installed_version(package: &str) -> String {
    let safe = shell_escape_single(package);
    run_command(&format!(
        "dpkg-query -W -f='${{Version}}' \"{}\" 2>/dev/null",
        safe
    ))
    .trim()
    .to_string()
}

fn get_available_versions(package: &str) -> Vec<String> {
    let safe = shell_escape_single(package);
    let output = run_command(&format!("apt-cache madison \"{}\"", safe));
    let mut versions = Vec::new();

    for line in output.lines() {
        let fields: Vec<String> = line.split('|').map(|f| f.trim().to_string()).collect();
        if fields.len() >= 2 {
            let v = fields[1].clone();
            if !v.is_empty() && !versions.contains(&v) {
                versions.push(v);
            }
        }
    }

    let installed = get_installed_version(package);
    if !installed.is_empty() && !versions.contains(&installed) {
        versions.insert(0, installed);
    }

    versions
}

fn fetch_expected_hash(backend_url: &str, package: &str, version: &str) -> Option<String> {
    let path = format!("/api/hash?package={}&version={}", package, version);
    let body = http_request("GET", backend_url, &path, None).ok()?;
    let value: Value = serde_json::from_str(&body).ok()?;
    value
        .get("sha256")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn post_backup_metadata(backend_url: &str, package: &str, previous_version: &str) -> Result<(), String> {
    let payload = json!({
        "package": package,
        "previous_version": previous_version,
        "captured_at": timestamp_str(),
        "backup_strategy": "metadata-only"
    })
    .to_string();
    http_request("POST", backend_url, "/api/backups", Some(&payload)).map(|_| ())
}

fn update_package(backend_url: &str, package: &str) -> Value {
    let previous_version = get_installed_version(package);
    if previous_version.is_empty() {
        return json!({"status":"error","message":"package not installed"});
    }

    let backup_result = post_backup_metadata(backend_url, package, &previous_version)
        .map(|_| "stored")
        .unwrap_or("failed");

    let safe = shell_escape_single(package);
    let update_cmd = format!(
        "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --only-upgrade \"{}\"",
        safe
    );
    let update_output = run_command(&update_cmd);

    let new_version = get_installed_version(package);
    if new_version == previous_version {
        return json!({
            "status": "error",
            "message": format!("Upgrade failed or no change. Output: {}", update_output),
            "package": package,
            "version": previous_version,
            "update_output": update_output
        });
    }

    let installed_sha256 = package_manifest_sha256(package);
    let expected_sha256 = if new_version.is_empty() {
        None
    } else {
        fetch_expected_hash(backend_url, package, &new_version)
    };

    let hash_matches = match &expected_sha256 {
        Some(expected) if !installed_sha256.is_empty() => Some(expected == &installed_sha256),
        _ => None,
    };

    let mut rollback = json!({"attempted": false, "status": "not-needed"});
    if hash_matches == Some(false) {
        let rollback_cmd = format!(
            "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y \"{}={}\"",
            safe,
            previous_version
        );
        let rollback_output = run_command(&rollback_cmd);
        rollback = json!({
            "attempted": true,
            "status": "completed",
            "output": rollback_output
        });
    }

    json!({
        "status": "ok",
        "action": "upgrade",
        "package": package,
        "previous_version": previous_version,
        "current_version": new_version,
        "backup": {
            "strategy": "metadata-only",
            "dashboard_store": backup_result
        },
        "verification": {
            "expected_sha256": expected_sha256,
            "installed_sha256": if installed_sha256.is_empty() { Value::Null } else { json!(installed_sha256) },
            "hash_match": hash_matches,
            "note": "official hash verification activates when backend provides package+version hash"
        },
        "rollback": rollback,
        "update_output": update_output
    })
}

fn change_package_version(backend_url: &str, package: &str, target_version: &str, action: &str) -> Value {
    let previous_version = get_installed_version(package);
    if previous_version.is_empty() {
        return json!({"status":"error","message":"package not installed"});
    }
    if target_version.is_empty() {
        return json!({"status":"error","message":"target version required"});
    }

    let backup_result = post_backup_metadata(backend_url, package, &previous_version)
        .map(|_| "stored")
        .unwrap_or("failed");

    let safe = shell_escape_single(package);
    let install_cmd = format!(
        "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y \"{}={}\"",
        safe, target_version
    );
    let change_output = run_command(&install_cmd);

    let current_version = get_installed_version(package);
    if current_version != target_version {
        return json!({
            "status": "error",
            "message": format!("Version change failed. Output: {}", change_output),
            "package": package,
            "current_version": current_version,
            "requested_version": target_version,
            "change_output": change_output
        });
    }

    let installed_sha256 = package_manifest_sha256(package);
    let expected_sha256 = if current_version.is_empty() {
        None
    } else {
        fetch_expected_hash(backend_url, package, &current_version)
    };

    let hash_matches = match &expected_sha256 {
        Some(expected) if !installed_sha256.is_empty() => Some(expected == &installed_sha256),
        _ => None,
    };

    let mut rollback = json!({"attempted": false, "status": "not-needed"});
    if hash_matches == Some(false) {
        let rollback_cmd = format!(
            "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y \"{}={}\"",
            safe,
            previous_version
        );
        let rollback_output = run_command(&rollback_cmd);
        rollback = json!({
            "attempted": true,
            "status": "completed",
            "output": rollback_output
        });
    }

    json!({
        "status": "ok",
        "action": action,
        "package": package,
        "requested_version": target_version,
        "previous_version": previous_version,
        "current_version": current_version,
        "backup": {
            "strategy": "metadata-only",
            "dashboard_store": backup_result
        },
        "verification": {
            "expected_sha256": expected_sha256,
            "installed_sha256": if installed_sha256.is_empty() { Value::Null } else { json!(installed_sha256) },
            "hash_match": hash_matches,
            "note": "official hash verification activates when backend provides package+version hash"
        },
        "rollback": rollback,
        "change_output": change_output
    })
}

fn json_escape(s: &str) -> String {
    s.replace("\\", "\\\\")
        .replace("\"", "\\\"")
        .replace("\n", "\\n")
        .replace("\r", "\\r")
        .replace("\t", "\\t")
}

fn send_json_response<W: Write>(stream: &mut W, json: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        json.len(),
        json
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn send_text_response<W: Write>(stream: &mut W, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {}\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    value.get(key)?.as_str().map(|s| s.to_string())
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
    let state = Arc::new(Mutex::new(AgentState::new()));
    let listener = TcpListener::bind("127.0.0.1:9090")
        .expect("Failed to bind port 9090");
    println!("Agent listening on http://localhost:9090");

    for stream in listener.incoming() {
        let state = state.clone();
        std::thread::spawn(move || {
            if let Ok(mut stream) = stream {
                let mut buf = [0; 8192];
                if let Ok(n) = stream.read(&mut buf) {
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let request_line = req.lines().next().unwrap_or("");
                    let path = request_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/");

                    if request_line.starts_with("OPTIONS") {
                        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nContent-Length: 0\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes());
                        return;
                    }

                    if request_line.contains("GET /health") {
                        send_json_response(&mut stream, "{\"status\":\"ok\",\"service\":\"agent\"}");
                    } else if request_line.contains("POST /scan") {
                        let scan = scan_packages_linux();
                        let mut st = state.lock().unwrap();
                        st.packages = scan;
                        let package_count = st.packages.len();
                        st.add_log("scan", &format!("scanned {} packages", package_count));
                        send_json_response(
                            &mut stream,
                            &json!({"status":"ok","packages_scanned": package_count}).to_string(),
                        );
                    } else if request_line.contains("GET /packages") {
                        let st = state.lock().unwrap();
                        let packages_json = st
                            .packages
                            .iter()
                            .map(|p| {
                                json!({
                                    "name": p.name,
                                    "version": p.version,
                                    "candidate_version": p.candidate_version,
                                    "update_available": p.update_available,
                                    "status": p.status
                                })
                            })
                            .collect::<Vec<_>>();
                        send_json_response(
                            &mut stream,
                            &json!({"status":"ok","packages":packages_json}).to_string(),
                        );
                    } else if request_line.contains("GET /package/versions") {
                        if let Some(name) = extract_query_param(path, "name") {
                            let installed = get_installed_version(&name);
                            let versions = get_available_versions(&name);
                            send_json_response(
                                &mut stream,
                                &json!({
                                    "status": "ok",
                                    "package": name,
                                    "installed_version": if installed.is_empty() { Value::Null } else { json!(installed) },
                                    "versions": versions
                                })
                                .to_string(),
                            );
                        } else {
                            send_json_response(&mut stream, "{\"status\":\"error\",\"message\":\"Missing name query\"}");
                        }
                    } else if request_line.contains("GET /package") {
                        if let Some(name) = extract_query_param(path, "name") {
                            let installed = get_installed_version(&name);
                            let upgrades = get_upgradable_map();
                            let candidate = upgrades.get(&name).cloned();
                            let payload = json!({
                                "status": "ok",
                                "package": name,
                                "installed_version": if installed.is_empty() { Value::Null } else { json!(installed) },
                                "candidate_version": candidate,
                                "update_available": upgrades.contains_key(&name)
                            });
                            send_json_response(&mut stream, &payload.to_string());
                        } else {
                            send_json_response(&mut stream, "{\"status\":\"error\",\"message\":\"Missing name query\"}");
                        }
                    } else if request_line.contains("POST /config") {
                        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                        let backend = extract_json_string(body, "backend_url").unwrap_or_default();
                        if backend.starts_with("http://") {
                            let mut st = state.lock().unwrap();
                            st.config.backend_url = backend.clone();
                            st.add_log("config", &format!("backend_url set to {}", backend));
                            send_json_response(&mut stream, &json!({"status":"ok","backend_url":backend}).to_string());
                        } else {
                            send_json_response(&mut stream, "{\"status\":\"error\",\"message\":\"backend_url must start with http://\"}");
                        }
                    } else if request_line.contains("GET /config") {
                        let st = state.lock().unwrap();
                        send_json_response(
                            &mut stream,
                            &json!({"status":"ok","backend_url":st.config.backend_url}).to_string(),
                        );
                    } else if request_line.contains("POST /packages/update") {
                        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                        let package = extract_json_string(body, "name").unwrap_or_default();
                        if package.is_empty() {
                            send_json_response(&mut stream, "{\"status\":\"error\",\"message\":\"Missing package name\"}");
                        } else {
                            let backend_url = {
                                let st = state.lock().unwrap();
                                st.config.backend_url.clone()
                            };
                            let result = update_package(&backend_url, &package);
                            let refreshed_packages = scan_packages_linux();
                            let mut st = state.lock().unwrap();
                            st.packages = refreshed_packages;
                            st.add_log("update", &format!("{} -> {}", package, result));
                            send_json_response(&mut stream, &result.to_string());
                        }
                    } else if request_line.contains("POST /packages/change-version") {
                        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                        let package = extract_json_string(body, "name").unwrap_or_default();
                        let version = extract_json_string(body, "version").unwrap_or_default();
                        let action = extract_json_string(body, "action").unwrap_or_else(|| "change-version".to_string());

                        if package.is_empty() || version.is_empty() {
                            send_json_response(&mut stream, "{\"status\":\"error\",\"message\":\"Missing package name or version\"}");
                        } else {
                            let backend_url = {
                                let st = state.lock().unwrap();
                                st.config.backend_url.clone()
                            };
                            let result = change_package_version(&backend_url, &package, &version, &action);
                            let refreshed_packages = scan_packages_linux();
                            let mut st = state.lock().unwrap();
                            st.packages = refreshed_packages;
                            st.add_log("change-version", &format!("{} {} -> {}", action, package, result));
                            send_json_response(&mut stream, &result.to_string());
                        }
                    } else if request_line.contains("POST /execute") {
                        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                        let cmd = extract_json_string(body, "command").unwrap_or_default();

                        if !cmd.is_empty() {
                            let output = run_command(&cmd);
                            let mut st = state.lock().unwrap();
                            st.add_log(&cmd, &output);
                            drop(st);

                            let json = format!(
                                "{{\"status\":\"ok\",\"command\":\"{}\",\"output\":\"{}\"}}",
                                json_escape(&cmd),
                                json_escape(&output)
                            );
                            send_json_response(&mut stream, &json);
                        } else {
                            send_json_response(&mut stream, "{\"status\":\"error\",\"message\":\"No command\"}");
                        }
                    } else if request_line.contains("GET /logs") {
                        let st = state.lock().unwrap();
                        let logs_json = st.logs
                            .iter()
                            .map(|e| {
                                format!(
                                    "{{\"time\":\"{}\",\"cmd\":\"{}\",\"out\":\"{}\"}}",
                                    json_escape(&e.timestamp),
                                    json_escape(&e.command),
                                    json_escape(&e.output)
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(",");
                        let json = format!("{{\"logs\":[{}]}}", logs_json);
                        send_json_response(&mut stream, &json);
                    } else if request_line.contains("GET /history") {
                        let st = state.lock().unwrap();
                        let hist_json = st.history
                            .iter()
                            .map(|h| format!("\"{}\"", json_escape(h)))
                            .collect::<Vec<_>>()
                            .join(",");
                        let json = format!("{{\"history\":[{}]}}", hist_json);
                        send_json_response(&mut stream, &json);
                    } else {
                        send_text_response(&mut stream, "404 Not Found", "Not found");
                    }
                }
            }
        });
    }
}
