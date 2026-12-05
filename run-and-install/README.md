# Build, run, and test

Run these Bash scripts from any directory. They resolve the project path automatically.
The Docker setup uses Linux host networking. Required tools: Docker with Compose v2,
Bash, curl, and Python 3. Rust is provided by Docker.

## Setup and start

```bash
./run-and-install/build.sh
# Edit .env with your database settings, JWT signing secret, and dispatcher bearer token.
./run-and-install/run.sh
./run-and-install/logs.sh
# Stop the local services when finished:
./run-and-install/stop.sh
```

`build.sh` checks the tools and creates `.env` from `.env.example` only if missing.
It preserves existing settings, builds the API image, and downloads Prometheus and Grafana images.
It does not install system packages or create a database.
The release Docker build uses the image's installed Rust 1.90 compiler without
installing development-only rustfmt/Clippy components. Cargo uses HTTP/1.1 for
dependency downloads and defaults to two compilation jobs. On a low-memory host,
build with one job:

```bash
docker compose --progress plain build --build-arg CARGO_BUILD_JOBS=1 api
```

If the build fails, the final Docker exit-code summary is not the root error.
Use `--progress plain` and check the preceding Cargo or registry error. DNS
resolution failures and dependency download timeouts require working network
access to Docker Hub and crates.io; rebuilding cannot fix a broken DNS resolver.
If Cargo downloads keep timing out and `test-code.sh` has already populated the
`device-api-test-registry` Docker volume, build with that dependency cache:

```bash
./run-and-install/build-cached.sh
```

This helper compiles current source with the existing lockfile and cached Linux
dependencies in offline mode, using one compilation job by default. It generates
a temporary Dockerfile from the real one, preserving its runtime stages. It tags
the same local API image as Compose, removes its temporary cache copy, and does
not restart containers. Override the cache volume with `CARGO_REGISTRY_VOLUME`
and the job count with `CARGO_BUILD_JOBS`. Missing cached dependencies fail with
an explicit offline Cargo error; no dependency version is changed. Docker image
resolution or uncached OS packages can still require network access.
The standard local Compose build also uses host networking for its RUN steps.

`run.sh` starts/recreates the API, RabbitMQ, Redis, Prometheus and Grafana without rebuilding.
Run `build.sh` again after code changes. It waits for the containers to run;
use `test-api.sh` to verify HTTP readiness. Press Ctrl+C to stop following logs.

Open http://localhost:3000 (initial login `admin` / `admin`) and select
**Dashboards → Device API** for response times, request rates, errors, CPU and memory.
Check http://localhost:9091/targets if graphs are empty. Generate API traffic and
allow at least two 15-second scrapes for rates to appear.
`stop.sh` stops all five local services and preserves their data volumes.

## Scripted Slack alerts

Create a Slack incoming webhook for your chosen channel, then run from the project root:

```bash
python3 ./run-and-install/setup-alerts.py
./run-and-install/run.sh
```

The script prompts for the webhook without displaying it. It creates the Slack
contact point and five Grafana-managed rules automatically: API unavailable for
1 minute (critical), p95 response time above 1 second for 5 minutes (warning), CPU
above 80% of one core for 5 minutes (warning), resident memory above 750 MiB for
5 minutes (warning), and HTTP 5xx ratio above 5% for 5 minutes (critical).
Rules evaluate every minute. Notifications include recovery messages, wait 30
seconds initially and repeat every 4 hours. HTTP alerts measure HTTP status, not
application error codes embedded in HTTP 200 responses. Missing API scrape data
alerts; missing traffic or process data does not trigger the other thresholds.

The webhook is stored in `monitoring/slack.local.env` with mode 600; both that file
and generated `monitoring/grafana/alerting/device-api.local.json` are Git-ignored
and excluded from Docker builds. Do not share rendered `docker compose config`
output: it includes environment values. Docker Compose 2.24+ is required for the
optional environment file. The script also accepts an already exported
`SLACK_WEBHOOK_URL`. Do not put a real webhook in a command saved to shell history.

No test message is sent by the setup script. Running Grafana activates the rules
and notifications. Inspect them in **Alerting → Alert rules**. To test downtime
locally, run `docker compose stop api`, wait roughly 2–3 minutes, then use
`./run-and-install/run.sh` to recover. Keep monitoring running throughout the test.

To change thresholds, edit `setup-alerts.py`, rerun it, and run `run.sh` to reload
Grafana. Provisioned rules are managed through files rather than edited in the UI.
Rules directly select the project Slack contact point, preserving existing global
notification policies. Existing Prometheus rules in `monitoring/alerts.yml` remain
separate and do not send these Slack notifications.

On a deployment server, copy/run the same setup script and apply with
`bash ci_cd/monitoring.sh start`.
The webhook and generated rules are local to that server and are not committed.

If using the SSH setup, keep your tunnel running in another terminal:

```bash
ssh -N -o ExitOnForwardFailure=yes \
  -L 127.0.0.1:3307:127.0.0.1:3306 SSH_USER@SSH_SERVER
```

This example assumes MySQL runs on the SSH server. For other
hosts, replace each forwarding destination with the address reachable from that server.

## API tests

Check the greeting and liveness endpoints without writing data:

```bash
./run-and-install/test-api.sh
```

To test DeviceStatus:

```bash
cp run-and-install/device-status.example.json run-and-install/device-status.local.json
# Edit device-status.local.json: set an active IMEI, valid user/business IDs,
# the observation time, and the actual telemetry values.
./run-and-install/test-api.sh --device-status run-and-install/device-status.local.json
```

Enter the username and password of an active Cloud database account. The password prompt
is hidden. Alternatively, the script accepts already-exported `CLOUD_USERNAME`
and `CLOUD_PASSWORD`.
It deliberately does not execute `.env` as shell code.

**The DeviceStatus test queues an update that can write to the configured database and broadcast to dashboards.**
A successful response confirms queue acceptance; check worker logs for persistence.
Without `device_activity`, it clears existing activity for that device, just like the endpoint.
The script does not automatically retry a POST. Exit status is nonzero for HTTP errors,
invalid responses, or a nonzero `ReaxiumResponse.code`.
Local JSON copies are excluded from Git and Docker build contexts.

For other HTTP addresses, override the URLs (these are independent of `.env` bind settings):

```bash
API_BASE_URL=http://127.0.0.1:8080 \
ADMIN_BASE_URL=http://127.0.0.1:9090 \
  ./run-and-install/test-api.sh
```

A successful liveness check alone does not prove the current database connection is healthy.
For a DeviceStatus save, look for `device status transaction committed` in API logs.
Broadcast failures return a nonzero application code with `database_saved=true` and a
`broadcast_status` of `failed` or `timed_out`. Do not repeat the POST when data was already saved.
Successful relay submission does not guarantee receipt by every dashboard client.

## Other commands

| Script | Purpose |
| --- | --- |
| `build.sh` | Check prerequisites, create `.env` if missing, build API, and download monitoring images |
| `run.sh` | Start API, dependencies and monitoring without rebuilding |
| `stop.sh` | Stop API, dependencies and monitoring; preserve data volumes |
| `logs.sh` | Follow the last 100 log lines and new logs |
| `test-api.sh` | Test the running HTTP endpoints |
| `test-code.sh` | Run formatting checks, Clippy, and ordinary automated tests in Docker |

`test-code.sh` uses named Docker volumes for the Cargo registry and build cache;
it does not create root-owned build files in the source checkout. Tests requiring
a live database are ignored by this command. The separate disposable-MySQL integration
test is documented in the project's main README.

To test a route start, update `json/begin-route.example.json` with valid database IDs,
then run:

```bash
./run-and-install/test-api.sh --begin-route run-and-install/json/begin-route.example.json
```

This writes `device_traffic` and `device_activity` and sends Vision/dashboard updates.
Configure `VISION_UDP_DESTINATION` and `VISION_TIMEZONE` in `.env`; the dashboard
uses `DEVICES_API_EXPORT_DEVICE_STATUS_URL` with `DISPATCHER_USERNAME` and `DISPATCHER_PASSWORD`. The script checks the response envelope, not just
HTTP 200. If the response says `database_saved: true`, do not resubmit the route start.

To finish a route, use `--end-route json/end-route.example.json` (from this directory),
or from the project root:

```bash
./run-and-install/test-api.sh --end-route run-and-install/json/end-route.example.json
```

Use valid IDs and `traffic_situation_id`. This inserts route-end traffic and removes
all activity rows for the device. It includes Vision and dashboard delivery; a saved
request must not be retried merely because the dashboard gateway is unavailable.

Multi-device datasets and concurrent HTTP/HTTPS tests are available in
[load-test/README.md](load-test/README.md). Export with
`python3 run-and-install/load-test/export-devices.py --limit 1000` from the project
root; the exporter is read-only. The k6 runner performs real writes and requires
an explicitly configured isolated test API URL and credentials.

To interrupt a route and automatically drop off its remaining passengers:

```bash
./run-and-install/test-api.sh --interrupt-route run-and-install/json/interrupt-route.example.json
```

Run from the project root and replace example IDs, trace and date with test data.
This uses the same credentials as `--end-route` and writes to the configured database.

### HTTP security checks

Run from the project root using the device data from the previous tests:

```bash
./run-and-install/test-security.sh
```

The script prompts for the Cloud username and hidden password, or reads
`CLOUD_USERNAME`/`CLOUD_PASSWORD`. It reuses the first row in
`run-and-install/devices.local.json`, including its device serial, driver/business
IDs, bus metadata and coordinates. Use `--driver-id ID` or `--device-serial SERIAL`
to select another row; authentication is not currently bound to those payload IDs.

Use `--base-url URL` for another API address or `--devices-file FILE` for another
dataset. Explicit resource flags still override automatic selection; see
`./run-and-install/test-security.sh --help`. Sessions use the existing Redis service;
no authentication migration or new tables are needed.

The script checks missing/invalid tokens on both status aliases, accepted telemetry,
refresh rotation, replay revocation, logout and logout-all. Resource-level 403 checks
are disabled and explicitly skipped. It verifies HTTP statuses and Bearer challenges,
and requires application code 0 for telemetry. It exits nonzero on the first failure
and removes private temporary credential/token files.

Use a dedicated test account and devices: successful calls queue real telemetry,
and logout-all revokes every session for that account. The generated status omits
`device_activity`, which clears existing activity when processed. To control the
payload, supply `--status-file /path/to/status.json`; the own serial, driver ID and
business ID can be read from that file instead of supplied as flags.

Real access-token expiry is explicitly skipped by default. Add `--wait-for-expiry`
to wait for the returned lifetime (normally 15 minutes), check HTTP 401 after
expiry, and verify that refresh still works. Queue acceptance does not establish
persistence or dashboard delivery. Password changes, account deactivation, worker
integrity, and database side effects are covered by the separate MySQL/Redis integration
tests rather than this HTTP script.
