# Patch Agent Deployment Guide

## 1) Current mode: all on one Linux machine

Run from the project root:

1. Make scripts executable:
   chmod +x deploy/run_local.sh deploy/stop_local.sh
2. Start everything:
   ./deploy/run_local.sh
3. Open dashboard:
   http://127.0.0.1:5173/index.html
4. Stop everything:
   ./deploy/stop_local.sh

Health checks:

- Backend: http://127.0.0.1:8080/health
- Agent: http://127.0.0.1:9090/health

## 2) Future mode: two Ubuntu machines

### Machine A (CLI): backend server

1. Clone project.
2. Start backend crate:
   cd saas_server
   cargo run
3. Allow inbound port 8080 from Machine B only.
4. Keep dashboard storage available in dashboard/storage.

### Machine B (GUI): agent + dashboard

1. Clone project.
2. Start agent in project root:
   cargo run
3. Point agent to backend machine:
   curl -X POST http://127.0.0.1:9090/config \
     -H "Content-Type: application/json" \
     -d '{"backend_url":"http://<CLI_MACHINE_IP>:8080"}'
4. Start dashboard:
   cd dashboard
   python3 -m http.server 5173
5. Open:
   http://127.0.0.1:5173/index.html
   Set Backend URL to http://<CLI_MACHINE_IP>:8080 and Save.

## 3) Update verification and rollback flow

When dashboard triggers package update:

1. Agent captures previous installed version.
2. Agent sends backup metadata to backend at POST /api/backups.
3. Agent runs apt package upgrade.
4. Agent computes installed package manifest SHA256.
5. Agent asks backend GET /api/hash?package=...&version=... for official hash.
6. If hash mismatch, agent attempts rollback to previous package version.

## 4) Seed official hashes on backend

Use this on the backend machine:

curl -X POST http://127.0.0.1:8080/api/hash \
  -H "Content-Type: application/json" \
  -d '{"package":"openssl","version":"3.0.2-0ubuntu1.20","sha256":"<official_hash_here>"}'

You can repeat for any package/version pair.

## 5) Notes

- Current implementation assumes Debian/Ubuntu package tools (dpkg, apt).
- Package upgrade commands generally need root privileges.
- For production split mode, prefer HTTPS and API authentication between agent and backend.
