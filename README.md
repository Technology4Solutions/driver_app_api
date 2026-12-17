# Rust REST API starter

`GET /` returns `Hello, world!`. Device status updates use the Java-compatible RabbitMQ workflow; `/device/DeviceStatus/update` remains available as an alias.
MySQL is connected at startup through a SQLx connection pool. Schema migrations are not included.

## Structure

- `services/device-api/src/lib.rs`: HTTP routes and application composition.
- `services/device-api/src/database.rs`: MySQL configuration and connection pool.
- `services/device-api/src/device_status/`: telemetry validation, authentication, persistence, and broadcasts.
- `services/device-api/src/main.rs`: configuration, listeners, and graceful shutdown.
- `services/device-api/src/telemetry.rs`: request counts and latency.
- `services/device-api/tests/http.rs`: Hello World and monitoring tests.
- `monitoring/`: optional Prometheus, alerts, and Grafana dashboard.
- `.github/workflows/ci.yml`: formatting, lint, tests, and release build.

The Cargo workspace supports additional services. Handlers share a SQLx MySQL connection pool.

## Run

Bash helpers for setup, build, start/stop, logs, and API tests are in
[`run-and-install/`](run-and-install/README.md). Start with `./run-and-install/build.sh`
and `./run-and-install/run.sh`.

Install Rust with rustup, then:

```sh
# If .env does not exist yet, copy .env.example to .env.
# Set the remote MySQL host, port, database, username, and password in .env.
cargo run -p device-api
curl http://localhost:8080/
# Hello, world!
```

Alternatively:

```sh
docker compose up --build -d
# Include optional monitoring:
docker compose --profile monitoring up --build -d
```

The API listens on localhost:8080. The separate admin listener on localhost:9090 exposes `/health/live` and `/metrics`. With monitoring enabled, Prometheus is at localhost:9091 and Grafana at localhost:3000 (initial local login admin/admin). Grafana includes a provisioned dashboard.

Local Compose uses Linux host networking for the API and monitoring. Prometheus
scrapes `127.0.0.1:9090`, and Grafana connects to `127.0.0.1:9091`.
Open Grafana's **Dashboards → Device API**. CPU and memory panels require rebuilding
the API image with the process collector.
Generate traffic with `curl http://127.0.0.1:8080/` and allow at least two 15-second
scrapes for rates. Check http://localhost:9091/targets if panels are empty.

Configuration is loaded automatically from `.env`; existing process environment variables take precedence. `.env` is excluded from Git and Docker build contexts. Use `.env.example` as a template.

Database parameters: `DB_HOST`, `DB_PORT`, `DB_NAME`, `DB_USER`, `DB_PASSWORD`, `DB_MAX_CONNECTIONS`, and `DB_CONNECT_TIMEOUT_SECONDS`. All are required for native execution. The API verifies the connection before opening HTTP listeners and closes the pool on graceful shutdown. `API_BIND`, `ADMIN_BIND`, and `LOG_LEVEL` configure listeners and logging. Set `LOG_LEVEL=INFO` (default) to emit INFO and ERROR logs, or `LOG_LEVEL=DEBUG` to emit INFO, DEBUG, and ERROR logs. Other values are rejected at startup. Restart the service after changing this setting.

Both native execution and Docker Compose connect to the existing remote MySQL server using the settings in `.env`. No database container is created. The database and user must already exist, and the server must be reachable from the API. The local Compose API uses Linux host networking, matching the dispatcher.
Database loopback addresses reach the host's MySQL server. The API and admin
listeners default to `127.0.0.1:8080` and `127.0.0.1:9090` respectively.
The standalone dispatcher listens on `127.0.0.1:8082` for HTTP and
`127.0.0.1:8585` for WebSocket. Configure its matching service credentials in
`DISPATCHER_USERNAME` and `DISPATCHER_PASSWORD`, and set
`DEVICES_API_EXPORT_DEVICE_STATUS_URL=http://127.0.0.1:8082/WebSocketPusher/dispatch`.
Restart the API after changing these settings.


## Test

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Tests run in-process without a database or external services and verify the Hello World response and monitoring isolation.

To also verify the MySQL connection using `.env`:

```sh
cargo test -p device-api --test database -- --ignored
```

JSON logs and Prometheus metrics are included. Alert notification delivery requires Alertmanager configuration later. The DeviceStatus endpoint requires shared JWT bearer authentication. The greeting and admin endpoints do not require authentication; keep the admin listener private.

## Device status update

`POST /api/DeviceStatus/updateStatus` follows the Java `reaxium-device-api` queue workflow.
The existing `/device/DeviceStatus/update` path is an alias. Both accept JSON in the
`ReaxiumParameters.DeviceStatus` envelope and keep the shared JWT bearer authentication
(Cloud database user credentials).

The HTTP handler validates input and publishes a persistent RabbitMQ message with a publisher
confirmation. It returns HTTP 200 once queued, before any database processing:

```json
{"ReaxiumResponse":{"code":0,"message":"Device Status queued","object":[]}}
```

Invalid payloads and queueing failures return HTTP 400 with envelope code 500 and
`Error reporting device status`. Authentication failures return HTTP 401/code 3.
A queued response does not mean a database write has succeeded. Unknown devices, filtered
updates, and worker failures are reported in logs rather than in the already-completed HTTP request.

The durable topic exchange `devicesAPIExchange` is bound to durable queue `devicesAPIQueue`
with `reaxium.devices.api.#`, matching Java. Each process has one consumer, prefetch 1,
and manual acknowledgements. Filtered updates and unknown devices are acknowledged;
processing errors retry up to three times, then remain in durable `<queue>.failed` queues. Saved messages are acknowledged before
asynchronous HTTP broadcasting; broadcast failures are logged and do not retry telemetry.
Dispatcher acceptance requires both a successful HTTP status and JSON with
`ReaxiumResponse.code = 0`. Invalid JSON, missing/nonzero codes and transport errors
are logged as broadcast failures. Successful replies log
`WebSocket dispatcher accepted message`. Acceptance does not confirm dashboard delivery.
Connections recover after broker outages. Startup requires RabbitMQ; publishing during an
outage fails instead of reporting success. Shutdown drains in-flight work within a bounded timeout.

Redis uses Java's `device:last_status_date:<imei>` key, the same date string, and a 24-hour TTL.
Updates with older/equal timestamps or less than 15 seconds since the last accepted update
are discarded. `DEVICE_STATUS_MIN_UPDATE_INTERVAL_SECONDS` overrides the interval.
The filter watermark advances after database persistence so failed writes remain retryable.
Filtering fails open when Redis is unavailable.
The Java status receiver does not pass coordinates to its filter, so this worker also uses
only timestamps. Rust performs the Redis check/update atomically across Rust replicas.

For accepted updates, the worker finds an active device by IMEI, inserts a location, upserts
status, and upserts activity (or deletes it when absent/null). `last_sync` is replaced from the
request, with missing/invalid values becoming NULL. `bus_info` remains NULL when omitted.
Activity timestamps use server processing time in UTC, rather than device time. Missing users
produce a NULL location user, as in Java. Rust retains one atomic transaction and device-row
locking, rather than reproducing Java's separate location/activity transactions. Rust also retains
strict date/coordinate/required-field validation. Charging accepts Java boolean/numeric values.

Status broadcasts now use HTTP `WebSocketPusher/dispatch`, with the envelope
`ReaxiumParameters.WebSocketPusher.content`, Java-style device/status/activity fields,
device serial as `gps_serial`, passenger ID lists, and `last_associated_traffic=3`.
The route stop join uses Java's `routes_stops_relationship` table. Dispatcher requests use
HTTP Basic authentication with `DISPATCHER_USERNAME` and `DISPATCHER_PASSWORD`
matching the target dispatcher. The standalone `driver-ws-dispacher` uses its
configured service credentials; the legacy Cloud endpoint uses a valid Cloud
account. Set these credentials in environment/Vault configuration.

```dotenv
APP_ENV=local
# Controls all dashboard broadcasts; blank/unset defaults to true.
BROADCAST_ENABLED=true
DEVICES_API_EXPORT_DEVICE_STATUS_URL=https://your-backend/school_bus_cloud/WebSocketPusher/dispatch
DISPATCHER_USERNAME=your_cloud_username
DISPATCHER_PASSWORD=your_cloud_password
RABBITMQ_URL=amqp://guest:guest@127.0.0.1:5674/%2f
REDIS_URL=redis://127.0.0.1:6381/
DEVICE_STATUS_QUEUE=devicesAPIQueue
DEVICE_STATUS_EXCHANGE=devicesAPIExchange
DEVICE_STATUS_ROUTING_KEY=reaxium.devices.api.#
DEVICE_STATUS_MIN_UPDATE_INTERVAL_SECONDS=15
```

`BROADCAST_ENABLED` is the single switch for status, routes, passenger
access and queued bulk-access broadcasts. Unset or blank defaults to `true` in all
environments; `APP_ENV` does not change that default. Set it to `false` to disable
all dashboard publication. Enabled broadcasts require a URL and Basic credentials
at startup. HTTP connection/request timeouts are 3 seconds. The former
`DASHBOARD_BROADCAST_ENABLED` setting is no longer read.

Compose includes persistent RabbitMQ and Redis services on loopback ports 5674/15674 and 6381,
separate from the Java local stack's ports. The host-networked API reaches them at
`127.0.0.1:5674` and `127.0.0.1:6381`. Start the dispatcher with its own
`build-run/run.sh`; it uses the same host network. For shared broker/cache services,
override the URLs;
using Java's queue means Java and Rust become competing consumers, so each message is handled
by only one of them. Use a distinct queue/exchange for isolated testing.

```sh
docker compose up --build -d api
curl -i http://127.0.0.1:8080/api/DeviceStatus/updateStatus \
  --user 'API_USERNAME:API_PASSWORD' -H 'Content-Type: application/json' \
  --data-binary @services/device-api/tests/fixtures/device_status.json
```

### Tests and troubleshooting

`cargo test --workspace` covers authentication, validation, endpoint routing, and unavailable
publisher behavior. The integration test requires disposable MySQL, RabbitMQ, and Redis:

```sh
TEST_DATABASE_URL='mysql://TEST_USER:TEST_PASSWORD@127.0.0.1:3306/device_api_migration_test' \
TEST_RABBITMQ_URL='amqp://guest:guest@127.0.0.1:5672/%2f' \
TEST_REDIS_URL='redis://127.0.0.1:6379/' \
  cargo test -p device-api --test device_status -- --ignored
```

The test verifies the database name before resetting fixture tables. It checks queue consumption,
filtering/TTL, activity updates/deletion, `last_sync`, rollback, poison-message recovery, HTTP
broadcast content/authentication, broadcast failure without requeue, restart with pending messages,
and disabled broadcasting. CI provisions all three services. Never use application services for tests.

Watch `docker compose logs -f api`. A queued HTTP response confirms broker acceptance only;
`device status transaction committed` confirms database writes. Processing failures identify the
failed table and operation. Broadcast failures occur after acknowledgement and do not undo saves.

## Start a route (ported from ReaxiumCloud)

`POST /DeviceTraffic/beginARoute` (also `/school_bus_cloud/DeviceTraffic/beginARoute`)
uses the same `.env` JWT bearer authentication as DeviceStatus. The payload is in
[`run-and-install/json/begin-route.example.json`](run-and-install/json/begin-route.example.json).
Numeric fields accept JSON numbers or numeric strings. Dates accept `YYYY-MM-DD HH:MM:SS`
and the Android device format `MM/DD/YYYY HH:MM:SS` (month first). Legacy doubled
time separators (`HH::MM::SS`) are also accepted. Optional `users_in_track` is a
comma-separated string, as in the original route activity DAO.

DeviceStatus, route traffic and UserAccess handlers accept repeated `application/json` Content-Type headers,
including comma-separated values produced when Apache combines headers from the
legacy Volley client. Only repeated JSON content types are normalized; authentication,
strict JSON parsing, payload validation and the request body size limit still apply.
Rejected bodies log a category (`missing_or_invalid_content_type`, `invalid_json_syntax`,
`invalid_json_data`, or `body_read_or_size_limit`) without logging credentials or payloads.

The handler inserts `device_traffic` with type **3** (route start), situation **1**,
a snapshot of the stop number/name, and the bus number looked up using the request’s
`bus_info` as `bus.bus_id`. It inserts
a new `device_activity` in the same transaction. Existing database triggers execute
normally; their writes roll back with the transaction when using transactional tables.
The endpoint requires the existing ReaxiumCloud schema, including the stop snapshot
columns. Test fixture SQL is **not** a production migration. A missing trigger definer
still needs correcting in MySQL; this port does not change database users or triggers.

After commit, it sends the original Vision route-start event **401** via UDP and
publishes `ROUTE_MAJOR_TRAFFIC` through the ReaxiumCloud HTTP dashboard gateway.
The dashboard payload matches `GET_DEVICE_TRAFFIC_INFO_BY_ID`; the port uses a bound
SELECT instead of calling that procedure. Channels use the device's most recent
traffic route, matching ReaxiumCloud. The two downstream operations are attempted
independently, each bounded by `DEVICE_STATUS_BROADCAST_TIMEOUT_SECONDS`.

Configure in `.env` (Compose passes these to the API):

```dotenv
VISION_UDP_DESTINATION=YOUR_VISION_SERVER_IP:10004
VISION_TIMEZONE=America/New_York
DEVICES_API_EXPORT_DEVICE_STATUS_URL=https://your-backend/school_bus_cloud/WebSocketPusher/dispatch
DEVICE_STATUS_BROADCAST_TIMEOUT_SECONDS=5
```

`VISION_UDP_DESTINATION` accepts an IPv4 `IP:port` or IPv6 `[IP]:port`. The local
`.env` initially uses the destination found in ReaxiumCloud; change it for your
environment. `VISION_TIMEZONE` interprets the device's local timestamp for Vision,
matching the legacy New York default. Ambiguous/nonexistent daylight-saving times
are reported as a Vision error. The UDP encoder preserves the original PHP wire
format (including its nonstandard header-length and coordinate padding).

The legacy HTTP-200 envelope is retained. Code `0` means the database committed
and applicable downstream sends completed. UDP has no receiver acknowledgement,
and HTTP dispatcher success does not confirm dashboard delivery. Inactive devices skip
Vision, as in the source. No interested businesses means no dashboard messages.
An empty Vision destination is reported as `vision_status: "not_configured"`,
not silently counted as success.

Code `3` with `object.database_saved: true` means the rows **are saved** but a
downstream step failed, timed out, or is unconfigured. The object includes both
inserted IDs and `vision_status`/`broadcast_status`. **Do not retry that POST**:
`trace_id` is not an idempotency key; repeated starts can create duplicate traffic
and activity rows. Database errors also return code `3`; inspect logs and rows
before retrying if a connection failed during commit.

Logs include per-table pending writes, a `begin route transaction committed` event
with both IDs, and final delivery statuses. A pending write log alone does not
prove the transaction committed. No `device_location` or `device_status` row is
written by this endpoint.

```bash
./run-and-install/run.sh
./run-and-install/test-api.sh --begin-route run-and-install/json/begin-route.example.json
```

The POST test prompts for credentials unless supplied through the shell environment.
Update the sample IDs/date/trace first: this command writes to your configured database
and sends to your configured downstream services. It does not retry the POST.

The ignored `begin_route` integration test requires a disposable MySQL database named
`device_api_migration_test`; it replaces the test schema. CI runs it after the existing
DeviceStatus integration test. It uses local UDP/HTTP receivers, verifies automatic
trigger writes, rollback, TIMESTAMP serialization, and truthful partial-failure responses.

## Send alarm notifications

`POST /Alarm/sendNotification` and `/school_bus_cloud/Alarm/sendNotification`
implement ReaxiumCloud's alarm traffic workflow. Use the same JWT bearer authentication
as the other driver API endpoints and `ReaxiumParameters.Notification` with required
`notification_type`, `device_id`, `stop_id`, `route_id`, `driver_id`, `trace_id`,
`latitude`, `longitude`, and `bus_info`. IDs and coordinates accept numeric strings;
`bus_info` must identify a positive bus ID. See
`run-and-install/json/send-notification.example.json`.

The notification type becomes `traffic_type_id`. The server supplies current time
in America/New_York and forces situation `1`, ignoring caller-supplied traffic date,
type and situation fields. The event is saved to `device_traffic`, including the
stop identity and the bus number from the latest route assignment (`assigned_bus`).
If that assignment has no usable bus number, it falls back to the bus identified by
`bus_info`;
`bus_info` retains the reported bus ID. Types 9, 17 and 22 also create an `alerts`
row linked by `device_traffic_id` when `alert_message` is nonempty (PHP also treats
`"0"` as empty). Omitting the message records traffic without an alert row. The required integer
`alerts.session_id` audit field is populated with the reporting `driver_id`, since
device API requests authenticate with JWT bearer authentication rather than a user session.

The shared pipeline publishes enriched traffic to interested business WebSocket
channels with the appropriate traffic label. Ordinary alarms skip Vision; route
start/end/interruption types retain the shared activity and Vision behavior. Type
14 here does not automatically drop passengers. No SMS, email or parent push is
sent directly.

Compared with PHP, this API retains the driver's JWT bearer authentication, stricter
input validation, atomic database writes and explicit downstream failure reporting.
Success returns code `0` and an empty object array; code `3` with
`object.database_saved: true` means the event was saved but delivery was incomplete.
Do not resubmit that event. Requests are not deduplicated by trace ID.

```bash
curl -i -H "Authorization: Bearer $ACCESS_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @run-and-install/json/send-notification.example.json \
  "$BASE_URL/Alarm/sendNotification"
```

## Send next-stop notifications

`POST /Alarm/sendNextStopNotification` and
`/school_bus_cloud/Alarm/sendNextStopNotification` accept the same JWT bearer authentication
and `ReaxiumParameters.Notification` fields as `sendNotification`. The
`notification_type` field is required and non-null, but its value is ignored:
this endpoint always saves traffic type **5**, situation **1**, and current server
time in America/New_York. Supplied traffic type, situation and date are ignored.

The shared notification pipeline saves `device_traffic`, resolves the route-assigned
bus number with the `bus_info` fallback, and publishes `ROUTE_MINOR_TRAFFIC` to
interested businesses. It does not create an `alerts` row, change device activity,
or send Vision packets, even if an `alert_message` or another notification type
is supplied. Delivery failures retain the existing `database_saved: true` response.

```bash
curl -i -H "Authorization: Bearer $ACCESS_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @run-and-install/json/send-next-stop-notification.example.json \
  "$BASE_URL/Alarm/sendNextStopNotification"
```

## Send skipped-stop notifications

`POST /Alarm/sendSkippedStopNotification` and
`/school_bus_cloud/Alarm/sendSkippedStopNotification` use JWT bearer authentication and
`ReaxiumParameters.Notification`, with the same required fields as next-stop requests.
`notification_type` is required and non-null but its value is ignored. Traffic type
is always **18**, situation **1**, and event time is current server time in
America/New_York. The service records a reported skipped stop; it does not detect
or independently verify skipped stops.

The event is saved in `device_traffic` and published as `ROUTE_MINOR_TRAFFIC` to
interested business channels. No `alerts` record, device activity change, passenger
drop-off or Vision packet is produced, even when an alert message is supplied.
To match ReaxiumCloud, `assigned_bus` comes only from the latest route assignment;
it does not use the `bus_info` fallback added to the other notification endpoints.
The shared Rust API retains JWT bearer authentication, stricter validation, transactional
writes and explicit delivery failure reporting (`database_saved: true` after a saved
event with incomplete publication). These operational behaviors differ from PHP.

```bash
curl -i -H "Authorization: Bearer $ACCESS_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @run-and-install/json/send-skipped-stop-notification.example.json \
  "$BASE_URL/Alarm/sendSkippedStopNotification"
```

## Send manual skipped-stop notifications

`POST /Alarm/sendManualSkippedStopNotification` and
`/school_bus_cloud/Alarm/sendManualSkippedStopNotification` use JWT bearer authentication
and `ReaxiumParameters.Notification`. Required fields are `device_id`, `stop_id`,
`route_id`, `driver_id`, `trace_id`, `traffic_date`, `latitude`, `longitude`, and
`bus_info` (a bus ID). `notification_type` is not required and is ignored.

The service forces traffic type **27** and situation **2**, preserves the supplied
`traffic_date` (America/New_York wall time, `YYYY-MM-DD HH:mm:ss`; legacy `::`
separators are accepted), and records the event in `device_traffic`. It resolves
stop identity and `assigned_bus` from the latest route assignment, without a
`bus_info` fallback, matching ReaxiumCloud. Publication uses `ALARM_TRAFFIC`.
No separate alert, activity change, automatic passenger drop-off or Vision packet
is produced. Shared Rust authentication, validation, transactions and delivery
failure reporting remain in place. See
`run-and-install/json/send-manual-skipped-stop-notification.example.json`.

## Send device traffic

`POST /DeviceTraffic/sendTraffic` and `/school_bus_cloud/DeviceTraffic/sendTraffic`
use the route endpoints' JWT bearer authentication and `ReaxiumParameters.DeviceTraffic`
payload. `traffic_type_id` is required (positive integer or numeric string);
`traffic_situation_id` defaults to `1`. Dates use `YYYY-MM-DD HH:mm:ss` and
`bus_info` is a positive bus ID string. See `run-and-install/json/send-traffic.example.json`.

Types 15/16 record stop arrival/departure without changing device activity or sending
Vision packets. Type 3 creates activity and sends Vision event 401; types 4/14 clear
device activity and send event 402. As in PHP, sending type 14 here does not perform
`interruptARoute`'s automatic passenger drop-offs. Other types leave activity unchanged
and skip Vision. Dashboard labels follow PHP's major/minor/access/alarm groups.

A nonempty `alert_message` for types 9, 17 or 22 inserts the corresponding delay alert
in `alerts`, with the traffic ID, route, bus, trace and event date. Traffic, activity
and alert writes share one transaction. Downstream failures report `database_saved: true`;
do not resubmit saved events.

```bash
./run-and-install/test-api.sh --send-traffic run-and-install/json/send-traffic.example.json
```

Update the example IDs, trace and date before testing. Rebuild the API image after
source changes: `docker compose up -d --build --no-deps api`.

## Interrupt a route

`POST /DeviceTraffic/interruptARoute` and
`/school_bus_cloud/DeviceTraffic/interruptARoute` use the same JWT bearer authentication
and payload validation as `endARoute`. Use a positive bus ID string for `bus_info`
and `YYYY-MM-DD HH:mm:ss` for `traffic_date` (legacy double colons also work).
`traffic_situation_id` is required.

The endpoint inserts device traffic type **14**, clears all activity for the device,
and automatically inserts passenger drop-offs (type **2**, situation **20**) for
boardings in the trace without a later drop-off. It preserves passenger boarding
metadata and uses the supplied stop/coordinates and server time in America/New_York,
matching ReaxiumCloud. Optional passenger snapshots (`stop_number`, `stop_name`,
`session_uid`, `assigned_bus`) are copied only when present in the `traffic` schema;
older schemas require no migration. MySQL timezone tables must include America/New_York.
These database changes and transactional triggers commit or roll back together.
After commit it sends Vision event **402** and the dashboard route event. Downstream
failure uses the existing `database_saved: true` response; do not resubmit saved events.

Replace the example IDs, trace and date with test data before running:

```bash
./run-and-install/test-api.sh --interrupt-route run-and-install/json/interrupt-route.example.json
```

## End a route

`POST /DeviceTraffic/endARoute` and `/school_bus_cloud/DeviceTraffic/endARoute`
use the same authentication, Vision settings and dashboard gateway as `beginARoute`.
See `run-and-install/json/end-route.example.json` for the payload. In addition to the
start-route fields, `traffic_situation_id` is required (a positive integer or numeric
string). The endpoint forces traffic type **4**, inserts a stop snapshot in
`device_traffic`, and deletes **all `device_activity` rows for the specified device**,
matching ReaxiumCloud. Other devices' activities are untouched. An empty activity
set is allowed. Both writes and transactional trigger writes commit or roll back together.

After commit, Vision receives event **402** and dashboards receive
`ROUTE_MAJOR_TRAFFIC` with `typeTrafficId: 4`. Delivery failures return code `3` with
`database_saved: true`, the traffic ID, `activities_deleted`, a null `device_activity_id`,
and both delivery statuses. Do not retry a saved event: trace IDs do not deduplicate
requests. The gateway can be started later, but missed broadcasts are not replayed.

```bash
./run-and-install/run.sh
./run-and-install/test-api.sh --end-route run-and-install/json/end-route.example.json
```

Update the example IDs and timestamp before testing. The POST writes to the configured
database, clears the device's activity, and sends to the configured Vision/dashboard
services. No new schema changes are required beyond those used for `beginARoute`.

For both route endpoints, `bus_info` must contain a positive bus ID as a string
(for example `"364"`). It is stored unchanged in `device_traffic.bus_info`;
`assigned_bus` is populated from `bus.bus_number` for that ID. This intentionally
differs from the original PHP route-assignment lookup. No entry in
`bus_routes_relationship` is needed. If the bus is missing or its number is NULL,
`assigned_bus` remains NULL and the API logs a warning. This change applies to
new traffic records; it does not backfill existing records.

Vision delivery for both route endpoints can be disabled with `VISION_ENABLED=false`
in `.env` (currently set locally). This skips the Vision lookup and UDP send and
logs `vision_status: "disabled"`; intentional disabling is not an application error.
Database writes and dashboard broadcasts still run, so dashboard failures still
produce code 3. To restore Vision, set `VISION_ENABLED=true` and recreate the API
with `./run-and-install/run.sh`. The existing destination is retained.

Dashboard delivery can be disabled temporarily with
`BROADCAST_ENABLED=false` in `.env`. This applies to routes, passenger
access, device status and bulk access. For routes, it skips dashboard data loading and
HTTP dashboard publication. Logs show `broadcast_status: "disabled"`. With Vision also
disabled, successful database commits return code 0; validation/database errors still
fail. No skipped messages are queued or replayed. Set the switch to `true` and recreate
the API to restore broadcasts. Existing gateway settings are retained.

## Jenkins and Swarm deployment (DEV / PROD)

This setup follows `reaxium-device-api` **develop, cb0f90e**, using the `ci_cd/`
layout and Vault workflow. It replaces the earlier root-level Jenkinsfiles and
per-environment dotenv-secret setup. Local Dockerfile, compose.yaml, .env and
run-and-install scripts retain their original behavior.

Configure two Jenkins jobs with these script paths:

- `ci_cd/JenkinsfileBuild`: BRANCH (default develop), BUILD_SIZE = PATCH / MINOR / MAJOR. Clones the selected branch,
  tests Rust, builds and pushes the API and RabbitMQ images for linux/amd64, then
  commits the incremented root VERSION to develop. VERSION starts at 0.1.0.
- `ci_cd/JenkinsfileDeploy`: BRANCH (default develop), CLIENT, ENVIRONMENT = DEV / PROD,
  DEPLOYMENT_TYPE = FULL_STACK / APPLICATION_ONLY / CLEAN_DEPLOYMENT,
  IMAGE_VERSION = LATEST or a published tag, and FORCE_DEPLOYMENT. LATEST resolves
  to the VERSION in the develop checkout; an explicit tag supports rollback.

Use the same Jenkins Vault setup as Java: vault-token credential, Vault URL
http://vault:8200, KV v2 paths `kv/jenkins/GITHUB_TOKEN` (token),
`kv/jenkins/HUB_DOCKER` (username/password),
`kv/jenkins/DEV_SSH_PRIVATE_KEY` or `PROD_SSH_PRIVATE_KEY` (username/private_key),
and `kv/jenkins/MACHINE` (`${CLIENT}_${ENVIRONMENT}_IP`). Git, Credentials Binding,
HashiCorp Vault and SSH Steps plugins are required. Configure SCM credentials on
the deploy job. The build defaults to Technology4Solutions/driver_app_api.git;
set Jenkins REPOSITORY_URL if the remote repository has a different name. Configure
both jobs' SCM against the actual repository; a local directory rename does not
rename the GitHub repository.

Deployment transfers a Git archive of ci_cd and VERSION to the target, rather than
storing a GitHub token in a remote clone URL. The remote account needs Docker and
write access to /home/ubuntu/installation/git_base_files. Authenticate Docker to
private images on the remote manager before deployment. Image authentication is
forwarded to Swarm. Jenkins secrets and temporary SSH keys are cleaned up afterward.

Runtime configuration matches Java's Vault model: create the external Swarm secret
`VAULT_TOKEN` on each target manager. The API and broker read the KV bundle at
`kv/reaxium_ci/device_api/${CLIENT}_${ENVIRONMENT}`, shared with the existing Java
device_api project. Defaults are Vault address
https://vault.reaxium.com with automatic KV-version detection using the mount tune
endpoint, matching the Java startup flow. If metadata is inaccessible, detection
falls back to KV v1 as Java does. Set VAULT_KV_VERSION=1 or 2 to override detection
for a known mount. VAULT_ADDR, VAULT_MOUNT and VAULT_BASE_PATH can also be set in
the deployment shell. Missing secrets stop startup.
DEV and PROD use separate Vault bundles on their respective target hosts, with two
API replicas by default. No filled development/production env files are required.
`VAULT_BASE_PATH` can override the shared project path. Application-only updates
apply that path to the API service; use FULL_STACK once when migrating an existing
deployment so RabbitMQ also receives the shared path. Its credentials must match
any existing RabbitMQ data volume. The target's VAULT_TOKEN must have read access
to the shared bundle. Other required application settings below still apply.

Populate each bundle with:

The Vault entrypoint defaults missing `DB_PORT` to 3306, `DB_MAX_CONNECTIONS`
to 5 and `DB_CONNECT_TIMEOUT_SECONDS` to 10 (a JDBC URL's port takes precedence
when deriving the database host). Explicit pool settings are validated before startup.

- DB_HOST, DB_PORT, DB_NAME, DB_USER, DB_PASSWORD; alternatively Java's
  SCHOOL_BUS_DATASOURCE_URL (jdbc:mysql://host:port/database),
  SCHOOL_BUS_DATASOURCE_USERNAME and SCHOOL_BUS_DATASOURCE_PASSWORD.
- REAXIUM_API_JWT_SECRET for signing tokens. Login credentials are verified against the Cloud database.
- RABBITMQ_USER and RABBITMQ_PASSWORD. They initialize the bundled broker and must
  continue to match existing broker storage. RabbitMQ and Redis have dedicated
  stack volumes and internal endpoints; host ports are not published.
- `DEVICES_API_EXPORT_DEVICE_STATUS_URL`, `DISPATCHER_USERNAME` and `DISPATCHER_PASSWORD`
  for enabled HTTP broadcasts. `BROADCAST_ENABLED`
  defaults to true in all environments; set false in the bundle to disable all broadcasts.
- Existing optional DEVICE_STATUS_*, VISION_*, DB_* settings, BROADCAST_ENABLED,
  RABBITMQ_URL and REDIS_URL can also be supplied. Route dashboard broadcasts and
  Vision delivery retain their application defaults; configure their endpoints
  or explicitly disable them in the bundle as appropriate.

The Rust stack contains API, RabbitMQ and Redis. It connects to the existing
school-bus database and does not create Java's separate application database.
It uses the same external overlay my_reaxium_api_network; deploy.sh creates that
network and initializes Swarm if necessary. The default stack is driver_app_api_stack,
with API port 8080 and internal admin port 9090. Use separate target hosts for DEV
and PROD, as in the Java workflow.

Manual commands mirror Java's deployment interface:

```bash
bash ci_cd/build.sh --versions
bash ci_cd/build.sh -t patch --platform linux/amd64
bash ci_cd/deploy.sh --client MARTIN_COUNTY --env DEV --all
bash ci_cd/deploy.sh --client MARTIN_COUNTY --env PROD --app --version 0.1.1
bash ci_cd/deploy.sh --status
bash ci_cd/deploy.sh --remove
python3 ci_cd/test-deployment.py
```

### Deployment monitoring with Grafana

DEV and PROD use Docker Swarm commands (`docker stack deploy`, `docker service`),
matching reaxium-device-api. Neither the Jenkins build agent nor the deployment
server needs the Compose plugin. Local development still uses Docker Compose.
The preflight checks monitoring files and `docker stack deploy` support. It does
not require `docker stack config`, which is absent from older Docker CLIs;
the stack file is parsed by `docker stack deploy` when monitoring is deployed.
Jenkins includes monitoring and the optional Slack setup script in its bundle.

After API convergence, every deployment starts/updates a separate monitoring
stack named `<API_STACK>_monitoring`, including APPLICATION_ONLY deployments.
Prometheus and Grafana are pinned to the deployment manager, where their files
and persistent volumes live. Readiness requires healthy containers. Configuration
is reapplied on every deployment; no Slack webhook is required.

Prometheus updates and rollbacks stop the old task before starting its replacement,
with a 60-second shutdown grace period. This prevents two tasks from opening the
same metrics volume and failing with `lock DB directory: resource temporarily unavailable`.
The volume and stored metrics are retained. Failed monitoring deployments also print
recent Prometheus logs to Jenkins.

Prometheus discovers all API replicas on internal port 9090 and retains 15 days
of metrics. CPU is measured per process (100% = one core); resident memory is API
process memory, not total host/container memory. Build a new API image to include
these process metrics if the deployed version predates them.

Manual commands on the deployment manager, from the deployment directory:

```bash
bash ci_cd/monitoring.sh start
bash ci_cd/monitoring.sh status
# For a custom API stack, append its name to these commands.
```

Monitoring ports are not published. On the manager, get Grafana's container IP:

```bash
docker ps --filter label=com.docker.swarm.service.name=driver_app_api_stack_monitoring_grafana
# Replace CONTAINER_ID with the ID from the previous command:
docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' CONTAINER_ID
```

From your laptop, replace GRAFANA_CONTAINER_IP and SERVER_IP:

```bash
ssh -N -L 3000:GRAFANA_CONTAINER_IP:3000 ubuntu@SERVER_IP
```

Open http://localhost:3000, log in initially with `admin` / `admin`, change the
password, and open **Dashboards → Device API**. The container IP can change after
redeployment; obtain it again when needed. Use the same procedure with the
Prometheus container and port 9090 to access its `/targets` page.

`deploy.sh --status` includes monitoring. `deploy.sh --remove` removes both
stacks while preserving volumes; CLEAN_DEPLOYMENT starts both again. To stop
only monitoring, run `bash ci_cd/monitoring.sh stop`. DEV and PROD use separate
target hosts, as for the API. Existing monitoring volumes use their original
names to retain data. If you previously started monitoring manually with Compose,
stop those old containers before migrating so both stacks do not share live data.

`--app` updates only the API in an existing stack. When the stack has no services,
it creates the full stack for the first deployment. A partial stack missing its API
requires `--all` (Jenkins `FULL_STACK`) to repair it. `--all` updates the complete Rust stack. `--force`
recreates API tasks. CLEAN_DEPLOYMENT removes the stack first and preserves volumes.
Rollbacks, paused updates and convergence timeouts fail the deployment job. The
script reports the failing deployment stage and prints service/task status on
convergence failures so Jenkins shows Docker errors before the SSH exception. The
health check verifies the HTTP listener after startup, not ongoing dependency health.
Tests in test-deployment.py are offline; Jenkins/Vault/Swarm integration requires
configured infrastructure. Ignored database integration tests remain in GitHub CI.

## Start merged routes

`POST /DeviceTraffic/beginAMergeRoute` and
`/school_bus_cloud/DeviceTraffic/beginAMergeRoute` use the JWT bearer authentication
and `ReaxiumParameters.DeviceTraffic`. Required fields are `device_id`, `route_ids`
(a comma-separated string, e.g. `"107,108"`), `driver_id`, `trace_id`, `latitude`,
`longitude`, `bus_info` (bus ID), and `traffic_date`. No stop ID is required.

For each route in input order, choose the nearest stop whose configured
`routes_stops_relationship.stop_ratio` contains the event location. If none contains
it, choose the nearest stop overall. Distances use Haversine with Earth radius
6,371,000 meters; equal distances retain route stop order. An empty stop set returns
an explicit error. Traffic type is forced to 3 and situation to 1; the supplied event
date is preserved. Each route creates its own `device_traffic` and `device_activity`
records, sends Vision event 401 when enabled, and publishes `ROUTE_MAJOR_TRAFFIC`.
`assigned_bus` uses that route's latest bus assignment, matching PHP, without a
fallback to `bus_info`. This does not create a combined route definition.

Each route commits independently. Earlier routes can remain saved after a later
stop-selection or database failure. Delivery failures are reported per route while
remaining routes are still processed. Full success returns code 0 and an empty
object array; errors return code 3 with `object.routes` containing attempted route
results. Inspect those results and the database before retrying; repeated route
IDs and repeated requests are not deduplicated. Compared with PHP, this API retains
JWT bearer authentication, stricter validation, per-route transactions, explicit missing
stop errors and downstream delivery reporting.

```bash
curl -i -H "Authorization: Bearer $ACCESS_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @run-and-install/json/begin-merged-route.example.json \
  "$BASE_URL/DeviceTraffic/beginAMergeRoute"
```

The isolated `merged_route_starts_select_stops_save_each_route_and_publish` test
uses the same disposable database as other integration tests. Run database tests
serially (`--test-threads=1`).

## End merged routes

`POST /DeviceTraffic/endAMergedRoute` and
`/school_bus_cloud/DeviceTraffic/endAMergedRoute` use the JWT bearer authentication
and `ReaxiumParameters.DeviceTraffic`. Use the merged-start fields plus required
`traffic_situation_id` (a positive integer or numeric string). The service forces
traffic type **4**, preserving the supplied situation, date and trace ID. Use the
trace ID of the run being ended. Stop selection and route-assigned bus lookup are
the same as merged start; no `stop_id` is required.

Each route records its own end event and clears **all device_activity rows for the
device**, including routes not listed in the request. Other devices are unaffected.
It sends Vision event **402** when enabled and publishes `ROUTE_MAJOR_TRAFFIC` for
each route. It does not automatically drop off passengers or create alerts.

Routes commit independently, with each route's traffic and activity deletion in a
transaction. A later failure can leave earlier routes saved and activity cleared.
Delivery failures report per-route saved status while remaining routes continue.
The response and operational differences from PHP match the merged-start endpoint.

```bash
curl -i -H "Authorization: Bearer $ACCESS_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @run-and-install/json/end-merged-route.example.json \
  "$BASE_URL/DeviceTraffic/endAMergedRoute"
```

## Interrupt merged routes

`POST /DeviceTraffic/interruptAMergedRoute` and
`/school_bus_cloud/DeviceTraffic/interruptAMergedRoute` use JWT bearer authentication and
the same `ReaxiumParameters.DeviceTraffic` fields as merged end. Supply the active
run's `trace_id`, comma-separated `route_ids`, event date, coordinates, bus ID and
required positive `traffic_situation_id`. Type is forced to **14**; situation and
event date are preserved.

Phase one processes every requested route: select a stop, insert `device_traffic`,
clear **all activity for the device**, attempt Vision event **402**, and publish
`ROUTE_MAJOR_TRAFFIC`. Route-assigned bus lookup matches PHP without a `bus_info`
fallback. No separate alert is created. Each route commits independently.

Only after all device events are saved, phase two reselects the stop for each route
and inserts automatic passenger drop-offs. It matches boarding records by **trace
ID only**, across devices and routes, when no later drop-off exists for the same
passenger and trace. The first route can therefore drop off all remaining passengers
at its selected stop. Original passenger/device/route/bus/audit metadata is retained;
stop identity and event coordinates come from the interruption. Drop-offs use type
**2**, situation **20**, message `Automatic drop off due to route interruption`, and
**current server time in America/New_York**, rather than the supplied traffic date.
MySQL timezone tables must contain America/New_York.

A failed route write or stop lookup prevents the passenger phase. A delivery failure
still allows all routes and passenger drop-offs to be processed. Passenger failure
leaves already committed device events and any earlier drop-offs intact. Code 3
includes per-route results and `passenger_dropoffs` results when attempted; inspect
the database before retrying. Full success is code 0 with an empty object array.
Shared Rust authentication, validation, transaction and delivery reporting conventions
are retained; there is no transaction covering the complete request.

```bash
curl -i -H "Authorization: Bearer $ACCESS_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @run-and-install/json/interrupt-merged-route.example.json \
  "$BASE_URL/DeviceTraffic/interruptAMergedRoute"
```

## Record passenger access

`POST /UserAccess/executeAnAccessOfAUserInABus` and
`/school_bus_cloud/UserAccess/executeAnAccessOfAUserInABus` use JWT bearer authentication
and `ReaxiumParameters.UserAccess`. Legacy Volley duplicate JSON content types are
normalized before strict JSON parsing. Logs identify request arrival, rejection reason,
and final database/publication status without logging credentials. With `LOG_LEVEL=DEBUG`,
logs also include the outgoing WebSocket gateway JSON object (including passenger data
and channels) before sending, and a confirmation after the gateway reports success.
These payload and confirmation logs are omitted at `LOG_LEVEL=INFO`.
Required fields are `user_id`, `device_id`,
`traffic_type`, `access_type`, `traffic_info`, `trace_id`, `latitude`, `longitude`,
`bus_info` (bus ID), `accessDate`, `stop_id`, `stop_id_by_distance`, `route_id`, and
`access_situation_id`. Numeric fields accept numeric strings. `accessDate` is a Unix
**millisecond timestamp**, converted to America/New_York and stored to whole seconds.
Replace the example timestamp with the actual event time.

The device supplies the decision: type 1 normally boards, type 2 drops off, and the
supplied type/situation are preserved. This is not RFID/password authentication or
an authorization decision. `access_id` is the first `user_access_data` row matching
user and access method, without a status filter, matching `GET_USER_ACCESS_ID`.
If no credential exists the database determines whether NULL is permitted; the
standard schema requires it and rejects the insert. No credential is fabricated.

The service inserts `traffic`, retaining trace, location, stops and bus ID.
Stop identity prefers a positive `stop_id_by_distance`, else `stop_id`. A missing
preferred stop produces NULL snapshots without a second lookup. Snapshots are
written when supported by the installed schema. `assigned_bus` is the latest route
assignment's bus number; there is no `bus_info` fallback. Existing database triggers
(such as `traffic_insert` writing `traffic_view`) execute within the transaction.

After commit, enriched passenger/route/stop data is published to business WebSocket
channels determined by the device's latest device traffic. Enrichment matches
`GET_TRAFFIC_INFO_BY_ID`, including its INNER JOIN on `stop_id_by_distance`.
Types 1/2 use `ACCESS_TRAFFIC`; other types use the shared traffic label mapping.
There is no Vision transmission, separate alert, device activity change, or direct
parent push/email/SMS in this service. Boardings with the same trace ID are available
to route-interruption automatic drop-offs.

Success returns application code 0, `SUCCESSFUL REQUEST`, and an empty object array.
Validation/storage errors use code 13 (JWT bearer authentication rejection uses HTTP 401/code 3). A publication failure reports code 13 with
`object.database_saved: true`, `traffic_id` and `broadcast_status`; do not resubmit
that saved event. Disabling broadcasts skips enrichment and network IO. Compared
with PHP, the API retains stricter validation, JWT bearer authentication, transactions,
sanitized error messages and explicit delivery reporting. It does not upsert or
ignore duplicates: the database's existing unique key remains authoritative.

```bash
curl -i -H "Authorization: Bearer $ACCESS_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @run-and-install/json/user-access.example.json \
  "$BASE_URL/UserAccess/executeAnAccessOfAUserInABus"
```

The isolated `user_access` database test uses `device_api_migration_test`, with the
same timezone data prerequisite as interruption tests. Run it separately from other
database tests because fixtures rebuild the same tables.

## k6 load tests

The CLI and DEV web runner cover all 16 business services individually, plus
route journeys and an all-services scenario. See
[load-test instructions](run-and-install/load-test/README.md#coverage-for-every-business-service)
for dataset requirements, commands, and verification.


### API error logs and Slack alerts

The monitoring deployment includes Loki (seven-day filesystem retention) and
Grafana Alloy. Alloy runs on every Swarm node and collects only containers whose
`com.docker.swarm.service.name` matches this deployment's API service. Loki and
Alloy are private to the monitoring network; no additional public ports are opened.
Alloy needs access to each node's Docker socket. Its read offsets persist in a
node-local volume, and its configuration is distributed through Swarm configs.

After pushing these changes, rerun Jenkins deployment with the existing API image
version. No API image rebuild is required. In Grafana, **Explore → Loki** should
show logs for `{service_name="driver-app-api"}`.

The provisioned alert **Device API recorded an ERROR log**, in the **Device API**
folder, checks every 30 seconds for JSON `level="ERROR"` events over the last two
minutes. It routes directly to the existing contact point **Slack alerts** in
Grafana organization 1; create/test that contact point before deployment. No Slack
webhook is stored in Git. Existing notification policies are preserved. File-
provisioned rules must be edited in the provisioning file, then redeployed.

Notifications group matching errors while the alert is firing. This is not one
Slack message per individual log line. Use Explore for the full log details.
Only JSON API ERROR events are matched; other stacks, warnings, plain-text
startup failures, and errors before collection begins are outside this rule.
Loki downtime produces an alert evaluation error rather than a normal result.

The new Loki and Alloy data volumes survive monitoring restarts/removal. Back up
Loki's volume if historical logs must survive losing the monitoring node. This
single-instance Loki setup follows the existing single-node monitoring storage
model; it is not a highly available logging cluster.

## Device attendance session events

`POST /api/Device/saveDeviceTrafficAttendance` uses the shared JWT bearer authentication
and accepts `ReaxiumParameters.Device`, matching the Java service. Example:

```json
{"ReaxiumParameters":{"Device":{"device_id":"42","activity_id":4,"place_id":5,"traffic_type_id":21,"traffic_attendance_date":"2026-11-15 10:20:30","trace_id":"session-1","user_id":6}}}
```

Only the envelope, Device object and non-null device ID are required. Empty device
IDs remain accepted, and other fields may be omitted/null, as in Java; database
constraints can still reject them during background processing. Numeric IDs accept
numeric strings. The event type and device timestamp are preserved without session
transition checks. Each event inserts a new `device_traffic_attendance` row; there
is no deduplication, user attendance insert, or broadcast.

HTTP 200/code 0 with `Device Attendance record queued` means RabbitMQ confirmed
publication, before persistence. Invalid payloads and publication failures return
HTTP 400/code 500 with `Error reporting Device attendance record`. Authentication
uses HTTP 401/code 3. JSON and legacy duplicate JSON
content types are supported; URL-encoded forms are not parsed.

The worker uses durable topic exchange `attendanceAPIExchange`, durable queue
`attendanceAPIQueue`, routing key `reaxium.devices.attendance.api.#`, one consumer
per process, and prefetch 1. Override with `DEVICE_ATTENDANCE_EXCHANGE`,
`DEVICE_ATTENDANCE_QUEUE`, and `DEVICE_ATTENDANCE_ROUTING_KEY`; connection uses
`RABBITMQ_URL`. These environment variables are optional. Startup requires this
queue connection. Sharing the Java queue creates competing consumers.

The worker acknowledges successful inserts. Failed events retry up to three times,
then remain in durable `<queue>.failed` queues. It reconnects after broker outages and drains on shutdown within 15 seconds.
Publisher confirmations and recovery follow the Rust status
worker conventions. The table must already exist; no schema migration is applied.

`cargo test --workspace` checks payload compatibility, authentication and error
responses without dependencies. The optional integration test verifies HTTP queue
acceptance, all stored fields, and duplicate insertion using disposable MySQL and
RabbitMQ (database name must be `device_api_migration_test`):

```sh
TEST_DATABASE_URL='mysql://TEST_USER:TEST_PASSWORD@127.0.0.1:3306/device_api_migration_test' \
TEST_RABBITMQ_URL='amqp://guest:guest@127.0.0.1:5672/%2f' \
  cargo test -p device-api --test device_attendance -- --ignored --test-threads=1
```

## Individual attendance access

`POST /api/Device/saveTrafficAttendance` records a user's attendance access through
RabbitMQ, matching the Java service. It uses the shared JWT bearer authentication and JSON
(including legacy duplicate JSON content types). Example payload:

```json
{"ReaxiumParameters":{"UserAccess":{"user_id":6,"device_id":"42","traffic_type":1001,"access_type":1,"traffic_info":"Check in","trace_id":"attendance-access-test-001","activity_id":4,"place_id":5}}}
```

Only the envelope, UserAccess object and non-null `user_id` are required by the
handler. Numeric IDs accept numeric strings. Missing other fields may fail database
constraints later. Each message inserts `traffic_attendance`: `traffic_type` maps to
`traffic_type_id` and `access_type` directly to `access_id`, with no credential lookup.
Device, user, activity, place, trace and traffic info are copied. The worker sets
`datetime` to server local processing time (configure the runtime timezone to match
Java if needed) and `session_uid` to 0. Client timestamps/session IDs are ignored.
There are no session transitions, duplicate checks, broadcasts or notifications.

HTTP 200/code 0, `traffic Attendance record queued`, confirms publication before
persistence. Validation/publication failures use HTTP 400/code 500,
`Error reporting Traffic attendance record`. Authentication failures return HTTP 401/code 3.
The durable queue is `trafficAttendanceAPIQueue`, exchange
`trafficAttendanceAPIExchange`, routing key `reaxium.devices.traffic.attendance.api.#`.
Override via `TRAFFIC_ATTENDANCE_QUEUE`, `TRAFFIC_ATTENDANCE_EXCHANGE`, and
`TRAFFIC_ATTENDANCE_ROUTING_KEY`; connection uses `RABBITMQ_URL`. Compose and Vault
support these settings. Sharing the Java queue creates competing consumers.

One worker per process consumes with prefetch 1, acknowledges inserts, retries
failures up to three times, then retains them in durable `<queue>.failed` queues.
It reconnects after outages and drains on shutdown within
15 seconds. Startup requires RabbitMQ; the table must already exist. Successful
inserts log the saved ID, user ID and trace ID. Verify the submitted trace in the
API's configured database:

```sql
SELECT * FROM traffic_attendance
WHERE trace_id = 'attendance-access-test-001'
ORDER BY traffic_attendance_id DESC;
```

Regular tests require no dependencies. The optional end-to-end test checks queueing,
field mappings and duplicate insertion against disposable MySQL/RabbitMQ:

```sh
TEST_DATABASE_URL='mysql://TEST_USER:TEST_PASSWORD@127.0.0.1:3306/device_api_migration_test' \
TEST_RABBITMQ_URL='amqp://guest:guest@127.0.0.1:5672/%2f' \
  cargo test -p device-api --test traffic_attendance -- --ignored --test-threads=1
```

After rebuilding/restarting, test with valid IDs and a unique trace ID:

```sh
curl -i -H "Authorization: Bearer $ACCESS_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @run-and-install/json/traffic-attendance.example.json \
  'http://localhost:8080/api/Device/saveTrafficAttendance'
```

## Bulk passenger access

`POST /api/DeviceAccess/bulkUserAccess` and its device-client alias
`/device/DeviceAccess/bulkUserAccess` accept `ReaxiumParameters.BulkUserAccess`
using the shared JWT bearer authentication. See
`run-and-install/json/bulk-user-access.example.json`. Replace the fixture IDs and
`accessDate` (Unix milliseconds) with valid test values before sending:

```sh
curl -i -H "Authorization: Bearer $ACCESS_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @run-and-install/json/bulk-user-access.example.json \
  http://localhost:8080/api/DeviceAccess/bulkUserAccess
```

The envelope must contain a nonempty array. As in Java, individual missing/null
fields are accepted at the HTTP boundary; incompatible field types are rejected.
Numeric strings are accepted. The server sets the internal `abulk` flag and does
not trust a client-supplied flag. Success is HTTP 200/code 0, `Device Access queued`;
validation/publishing failures are HTTP 400/code 500, `Error reporting device access`.
Authentication failures return HTTP 401/code 3. JSON and duplicate legacy
JSON content types are supported; URL-encoded forms are not parsed.

The durable topic exchange `devicesAccessAPIExchange`, queue `devicesAccessAPIQueue`,
and routing key `reaxium.devices.access.api.#` match Java. Override them using
`DEVICE_ACCESS_EXCHANGE`, `DEVICE_ACCESS_QUEUE`, and `DEVICE_ACCESS_ROUTING_KEY`;
connections use `RABBITMQ_URL` and `REDIS_URL`. Compose and Vault support these
settings. Startup requires the queue connection. One Rust consumer per process
uses manual acknowledgements and prefetch 5 (Java scales from one to two consumers).
Publishing uses persistent messages with confirmed routing; broker outages fail
HTTP publication. The connection recovers and shutdown drains within 15 seconds.
The worker also understands Java single-access messages sharing the same queue.
Sharing the queue with Java creates competing consumers; use separate topology for
isolated tests.

For each record, credential lookup matches user ID and access method without a
status filter; the first matching `user_access_data_id` becomes `traffic.access_id`.
Route assignment uses the latest related bus number; submitted `bus_info` remains
separate. Redis reads Java's credential objects and route/bus keys. Route/bus and
negative credential values use Java's shared keys and four-hour TTL. Positive
credential IDs have a separate `rust:device:user_creds_id:<user>:<method>` key with
the same TTL, avoiding incomplete or secret-bearing objects in the Java cache.
Redis failures fall back to database lookup. Missing credentials and invalid dates
skip that record. If nothing can be saved, the message enters retry handling.

The worker inserts passenger `traffic` in one transaction, preserving supplied
types/situations, trace, route, stops and location. `accessDate` is converted to
America/New_York and truncated to whole seconds. Snapshot stop identity prefers
a positive distance stop, otherwise the explicit stop. Current server local time
sets `last_update` when supported. Existing unique keys remain authoritative; SQL
errors roll back the batch, matching Spring's rollback-only behavior after a
repository persistence error. This is not an attendance-table insert or a boarding
authorization decision.

After commit, enriched traffic with Java's constant `ACCESS_TRAFFIC` label is sent
to the HTTP WebSocket dispatcher. It uses `BROADCAST_ENABLED`,
`DEVICES_API_EXPORT_DEVICE_STATUS_URL` and `DISPATCHER_USERNAME` and `DISPATCHER_PASSWORD`, following
the status worker's configuration. Missing enrichment or HTTP failures are logged
without retrying committed traffic. No Crisis/Vision call or direct parent
notification is added. HTTP queue acceptance is not a database or broadcast result.

All four asynchronous workers retain failed payloads. Status and attendance failures,
and non-integrity access failures, retry up to three times with a one-second delay
and a persistent `x-retry-count` header. Access constraint/duplicate failures go
directly to the failed queue. Exhausted access messages also attempt to save the
existing `messages` error record with topic `DEVICE_ACCESS` and status `ERROR`.

Each source queue has a separate durable `<queue>.failed` queue, declared without
changing existing source queue arguments. Originals are acknowledged only after
RabbitMQ confirms a persistent, routed retry or failed-queue copy. If recovery
publication fails, the original is requeued. Failed queues have no automatic
consumer or expiry: monitor their depth, repair the underlying cause, then replay
reviewed messages to the source queue through the default exchange, resetting
`x-retry-count`. No database migration or Android change is required.

Delivery remains at least once: a crash or lost acknowledgement after commit can
cause redelivery. This change does not add database idempotency or reinterpret
`trace_id` as a unique event ID. Check database state before replaying parked events
to avoid duplicate records. HTTP code 0 continues to mean broker acceptance,
not database persistence.

Queue recovery regression tests (use disposable RabbitMQ and Redis):

```sh
TEST_RABBITMQ_URL=amqp://guest:guest@127.0.0.1:5672/%2f \
TEST_REDIS_URL=redis://127.0.0.1:6379/ \
cargo test --locked --lib -- --include-ignored queue_recovery device_status::filter
```

Parked messages retain their signed authorization context. Replaying an expired
or revoked context cannot bypass authorization; resubmit through the authenticated
API with a valid authorized session after reviewing database state.

Regular tests verify envelopes, aliases, authentication and Java-compatible scalar
conversion. An ignored integration test verifies queueing, missing-credential
skipping, field mappings, date truncation, whole-batch duplicate rollback, and
retry exhaustion/error persistence, cache TTL, and post-commit delivery failure
against disposable services with a local mock WebSocket gateway:

```sh
BROADCAST_ENABLED=false \
TEST_DATABASE_URL='mysql://TEST_USER:TEST_PASSWORD@127.0.0.1:3306/device_api_migration_test' \
TEST_RABBITMQ_URL='amqp://guest:guest@127.0.0.1:5672/%2f' \
TEST_REDIS_URL='redis://127.0.0.1:6379/15' \
  cargo test -p device-api --test device_access -- --ignored --test-threads=1
```

Use a disposable Redis database and MySQL database named
`device_api_migration_test`; fixtures rebuild traffic-related tables. Run database
tests serially. Verify actual saved events using your unique trace ID:

```sql
SELECT * FROM traffic WHERE trace_id = 'bulk-access-test-001';
SELECT id, title, topic, status, device_id FROM messages
WHERE topic = 'DEVICE_ACCESS' ORDER BY id DESC LIMIT 10;
```


## Seating chart sync

`POST /seating_chart/SeatingChart/sync` and its `/school_bus_cloud` alias accept
JSON under `ReaxiumParameters.SeatingChart` with `busNumber` and
`seatsOutOfSync`. The endpoint validates the request, stores the seat list as
JSON in `seating_chart_message`, sets `created_at` to America/New_York wall time,
and leaves `processed_at` null. It returns `ReaxiumResponse` code `0`, message
`SUCCESSFUL REQUEST`, and an empty object array after the insert. Validation
and database errors return code `3` with an empty object array. Driver API uses
its existing Bearer token.

The Cloud `SeatingChartMessage` job consumes these rows later, checks seat
ownership and timestamps, applies accepted changes, and writes audit rows. The
driver API and Cloud job must use the same database for the queued uploads to
be processed.

## Inspection photo upload

`POST /Inspection/uploadPhoto` and `/school_bus_cloud/Inspection/uploadPhoto`
accept multipart form data with a `photo` file, `inspection_form_id`, `device_id`,
optional `photo_uid`, and optional `file_name`. JPEG, PNG, and GIF uploads are
limited to 2 MiB. The endpoint verifies that the inspection form line exists,
sanitizes the device ID and photo UID, and writes the file to
`INSPECTION_PHOTO_FOLDER_FULL_PATH` (default
`/var/www/html/assets/inspection_photos/`). It inserts the public URL, filename,
and UTC creation time into `inspection_form_photo`.

A retry with the same inspection form ID and nonempty photo UID returns the
existing URL with `duplicate: true`. A new upload returns `photo_url` and
`file_name` in a one-element `ReaxiumResponse.object` array with code `0` and
message `SUCCESSFUL REQUEST`. Validation, file, and database failures return
code `3` and the Cloud error message. Driver API uses its existing Bearer token.

Set `INSPECTION_PHOTO_HOST_PATH` to a writable directory shared with the asset
server serving `ASSETS_SERVER_FOLDER/inspection_photos/`. Every Swarm node
hosting an API replica needs access to that directory; a full stack update adds
the mount to an existing service.

## Referral photo upload

`POST /Referral/uploadPhoto` and `/school_bus_cloud/Referral/uploadPhoto` accept
multipart form data with a `photo` file and fields `referral_id`, `device_id`,
optional `photo_uid`, and optional `file_name`. Older clients can send JSON under
`ReaxiumParameters.Referral` with `referral_id`, `device_id`, `photo_base64`, and
optional `photo_uid` and `file_name`. The upload allows JPEG, PNG, or GIF content
up to 8 MiB. It sanitizes the device ID and photo UID for the generated filename,
writes to `REFERRAL_PHOTO_FOLDER_FULL_PATH` (default
`/var/www/html/assets/referral_photos/`), and inserts `referral_photo` with the
file path and public URL.

When `referral_photo.photo_uid` exists, a retry with the same referral ID and
nonempty photo UID returns the existing URL with `duplicate: true`. The endpoint
also works before that column is deployed, inserting without it. A new upload
returns `photo_url` and `file_name` in a one-element `ReaxiumResponse.object`
array, with code `0` and message `SUCCESSFUL REQUEST`. Validation, file, and
database failures return code `3` with the Cloud error message. Driver API uses
its existing Bearer token.

Set `REFERRAL_PHOTO_HOST_PATH` to a writable directory shared with the server
serving `ASSETS_SERVER_FOLDER/referral_photos/`. Every Swarm node hosting an API
replica needs access to that directory; a full stack update is needed to add the
mount to an existing service.

## Device user photo upload

`POST /Users/uploadAPictureFromDevice` and
`POST /school_bus_cloud/Users/uploadAPictureFromDevice` accept multipart form data
with `user_id` and a file field named `user_photo`. The upload allows JPEG, PNG,
or GIF content up to 1,000,000 bytes. It writes
`<user_id>_profile_image.<detected extension>` in `USER_PICTURE_FOLDER_FULL_PATH`
(default `/var/www/html/assets/reaxium_user_images/`), then stores
`ASSETS_SERVER_FOLDER + /reaxium_user_images/ + filename` in `users.user_photo`.
The success response has code `0`, message `User picture updated.`, and the URL
in a one-element object array. It reports success even if the user ID matches no
database row, as Cloud does. Missing `user_id` and file validation failures use
code `2`; database errors use code `3`. The API uses its existing Bearer token.

The asset directory must be writable by container UID 65532 and shared with
the server serving `ASSETS_SERVER_FOLDER`. Set `USER_PICTURE_HOST_PATH` to that
shared host directory for local Compose and Swarm. Every Swarm node hosting an
API replica needs access to the same shared directory.
Existing Swarm services need a full stack update to receive the new bind mount;
an image-only service update does not change mounts.

## RFID card availability

`POST /RFID/lookupIfIsAvailableRFIDCard` and
`POST /school_bus_cloud/RFID/lookupIfIsAvailableRFIDCard` accept
`{"ReaxiumParameters":{"RFIDValidation":{"rfid_code":"CARD-123"}}}`.
Any matching `user_access_data` row, regardless of access type or status,
returns code `10`, message `Card id number already configured.`, and an empty
object array. No match returns code `0`, message `Card number available`, and
an empty object array. Validation errors use the same codes as
`RFID/validateRFIDCard`; database errors return code `3`. Driver API requires
its existing Bearer token.

## RFID card reset

`POST /RFID/resetAnRfidCardFromSystem` and
`POST /school_bus_cloud/RFID/resetAnRfidCardFromSystem` accept
`{"ReaxiumParameters":{"RFIDValidation":{"rfid_code":"CARD-123"}}}`.
They set `rfid_code` to `NULL` on every matching `user_access_data` row, regardless
of access type or status. No match is still a success. The success envelope has
code `0`, an empty object array, and message `RFID Card successfully restored `
(including its trailing space). The request validation and error codes match
`RFID/validateRFIDCard`. Driver API requires its existing Bearer token.

## RFID card validation

`POST /RFID/validateRFIDCard` and
`POST /school_bus_cloud/RFID/validateRFIDCard` accept
`{"ReaxiumParameters":{"RFIDValidation":{"rfid_code":"CARD-123"}}}`.
The lookup uses the first matching `user_access_data` row, without access-type
or status filters. A matching user returns code `0`, message
`Card already registered in system`, and the complete user with nested `business`
in a one-element object array. A missing card returns code `404` and
`This card is not configured for any user`; a missing user returns code `404`
and `The user id of this card is not registered in our system, contact Reaxium Support`.
Missing fields return code `2`, an invalid JSON header returns code `4`, and
internal errors return code `3`. Driver API requires its existing Bearer token.

## RFID card assignment

`POST /RFID/saveRFIDInformation` and
`POST /school_bus_cloud/RFID/saveRFIDInformation` accept a flat JSON body such as
`{"rfidCardNumber":"CARD-123","user_id":7}`. Both fields must be present and
non-null. Any existing `user_access_data` row with that card number rejects the
request, including a row for the same user or an inactive row. A free card creates
a new row with access type `3` and status `1`; the response contains that row in
a one-element `ReaxiumResponse.object` array, code `0`, and message
`SUCCESSFUL REQUEST`. Missing fields return code `2`. Cloud's duplicate-card
exceptions have code `0` and return their exception message with an empty object
array; this endpoint preserves that response. Driver API requires its Bearer
token, as it does for other protected endpoints.

## Biometric enrollment

`POST /Biometric/biometricAccess` and
`POST /school_bus_cloud/Biometric/biometricAccess` enroll a fingerprint using
`{"ReaxiumParameters":{"user_id":1,"biometricHexaCode":"<base64 fingerprint feature>"}}`.
An existing type 2 `user_access_data` record has its `biometric_code` replaced;
otherwise one is created. The user’s `fingerprint` flag becomes `TRUE`.
The success envelope has code `0`, message
`Biometric information saved successfully`, and an empty `object` array.
Missing fields return code `2`, an invalid JSON header returns code `4`, and
database errors return code `3`. As with the other Driver API endpoints, access
requires a Driver API Bearer token rather than the Cloud service’s Basic header.

## JWT authentication

All protected device API endpoints now require `Authorization: Bearer <access_token>`;
Basic headers are rejected. Existing endpoint aliases and application error envelopes
are preserved. The public greeting and private admin listener keep their existing behavior.

Configure `REAXIUM_API_JWT_SECRET` with a random secret of at least 32 bytes, for example
from `openssl rand -hex 32`. Use the same secret across API replicas and keep it separate
from the API password. Local Compose passes this setting through; for Swarm add it to
the application's Vault bundle before deploying. Changing it invalidates issued tokens.

Request a token with `POST /api/auth/token`, `Content-Type: application/json`:

```json
{"username":"<Cloud user_login_name>","password":"<Cloud password>"}
```

A successful response is HTTP 200:

```json
{"access_token":"<signed JWT>","token_type":"Bearer","expires_in":900,"refresh_token":"<random token>","refresh_expires_in":64800}
```

Invalid credentials return HTTP 401; malformed JSON or missing fields return HTTP 400.
Login queries the Cloud `user_access_data` table (singular, as mapped by
ReaxiumCloud) using `user_login_name`, `access_type_id = 1`, and `status_id = 1`.
The submitted password is verified against `user_hash_password` with bcrypt,
including PHP's `$2y$` hashes. Passwords remain case sensitive; no plaintext
fallback is used. Missing, invalid, or nonmatching hashes reject login.
Database failures return HTTP 503 without issuing a token.

The JWT subject is the matched Cloud `user_id`. Tokens use HS256 with validated
expiration, issuer, audience, a positive user subject and a Redis-backed session ID.
Access tokens expire after 15 minutes; use `/api/auth/refresh` to rotate credentials.
Every protected request checks current session/account validity. See the session
session authentication section below for Redis configuration.
The database account needs SELECT access to `user_access_data` and `users`.
No configured login username/password or Basic authentication aliases are used.
The signing secret continues to come from environment/Vault configuration.
Outbound integrations use `DISPATCHER_USERNAME` and `DISPATCHER_PASSWORD`.
Use HTTPS when sending credentials or bearer tokens outside localhost.

Clients must obtain a token before calling protected endpoints. `test-api.sh` and
the k6 route runner now perform this login automatically using the existing API
`CLOUD_USERNAME`/`CLOUD_PASSWORD` inputs containing valid Cloud account credentials. Outbound dashboard/dispatcher authentication and the
k6 web control panel's own Basic login are separate and retain their existing behavior.

### Session authentication

Sessions use the existing Redis service configured through `REDIS_URL`. No new
MySQL tables or schema migration are required. Cloud `users` and `user_access_data`
remain the source of login credentials and account status; authentication only
reads those tables. Keep Redis AOF persistence and its existing volume enabled.
If session state is lost or evicted, the affected client must log in again.

Business boundaries are checked before handlers write or publish. Device IDs
(`device_id` / `deviceId`) and serials (`device_imei` / `device_serial`) in
`ReaxiumParameters`, including nested offline batches, must be linked through
`device_business` to the authenticated user's database `users.business_id`.
Explicit `business_id` / `businessId` values must match that business too.
Student search and user creation (`Users/allUsersWithFilterForDevice`,
`Users/createUser`, `Users/createStakeholderUser`, including `/school_bus_cloud`
aliases) also accept directly linked schools from `business_relationship`
(`business_id_owner` = authenticated business, `business_id_worker` = school),
matching the existing student-management relationship. This exception never
permits devices belonging solely to another business and does not apply to
queued traffic or attendance.
Drivers can switch between devices linked to their business, including devices
linked to several businesses. No fixed driver/device assignment, route assignment,
or equality between passenger `user_id` and token subject is imposed. A foreign,
unknown, or unassociated target returns HTTP 403 before processing any batch item;
database failures return 503. No database migration or new Vault keys are needed.
This checks submitted device and business targets; it does not add ownership checks
for resources addressed solely by another identifier, such as a referral ID.

`POST /api/auth/token` accepts `{"username":"...","password":"..."}` and
returns a 15-minute `access_token`, a `refresh_token`, `expires_in`,
`refresh_expires_in`, and `token_type: "Bearer"`. Refresh tokens have a random
128-bit session locator and a random 256-bit secret, encoded as 96 hexadecimal
characters. Redis stores a hash of the complete token, not its plaintext. Sessions
expire at **04:00 UTC on the day after the original login date**, without sliding
extension. A December 17 login at 10:00 UTC expires December 18 at 04:00 UTC;
a December 17 login at 23:59 UTC has the same cutoff. `refresh_expires_in` reports
the actual remaining lifetime (the example above uses 18 hours).
Refresh is valid on the issue day, then only before 04:00 the following day.
Older, future-dated, malformed and legacy sessions lacking `issued_at` are rejected.
Rotation keeps the original issue time and deadline. At exactly 04:00 the session
is invalid, without JWT clock tolerance extending this deadline. Access JWTs
still have a 900-second lifetime, but admission also requires an active backing
session. Existing sessions require a new password login after deployment.

- `POST /api/auth/refresh` accepts `{"refresh_token":"..."}` and returns a new
  access/refresh pair. Save the new refresh token after every success and serialize
  refresh requests. Reusing a consumed token revokes the entire session. A forged
  token with a known session locator cannot revoke it. If a refresh response is
  lost, log in again rather than retrying the old token.
- `POST /api/auth/logout` requires an access Bearer token and revokes its session.
- `POST /api/auth/logout-all` requires an access Bearer token and invalidates all
  existing sessions for that account using a Redis generation value.

Refresh rotation and replay detection run atomically in Redis Lua. Consumed token
hashes share the current token's Redis hash and TTL, so they cannot be independently
evicted. Missing sessions or generation values are rejected; they are not recreated
by access requests. Logout-all generations use fresh random values, preventing a
missing/evicted generation key from restoring older sessions.

Protected endpoints check the current Cloud account and password hash on every
request. Password changes, disabled login credentials and inactive accounts
invalidate access and refresh tokens. Missing, invalid, expired or revoked access
tokens return HTTP **401** with `WWW-Authenticate: Bearer`. MySQL or Redis failures
return **503**, without falling back to offline token validation. Old JWTs without
Redis-backed sessions require a fresh login.

Queue messages contain a server-signed identity and a digest binding that identity
to the payload. Workers verify signatures and session validity before processing.
Drain old queues before deploying; legacy messages without signed context are
rejected. `REAXIUM_API_JWT_SECRET` is also used for queue verification, so rotating
it invalidates queued messages signed with the previous key. Workers also recheck device/business boundaries against current database relationships.

Dispatcher authentication remains Basic using
`DISPATCHER_USERNAME`/`DISPATCHER_PASSWORD`, independently of client sessions.

The disposable session test uses MySQL and Redis:

```bash
SECURITY_DATABASE_URL=mysql://user:password@localhost/device_api_security_test \
SECURITY_REDIS_URL=redis://localhost:6381/ \
  cargo test -p device-api --lib security_tests::redis_sessions_rotation_replay_and_revocation_without_schema_changes -- --ignored
```

Use a disposable Redis instance and the exact MySQL database name
`device_api_security_test`. The test recreates its `users` and `user_access_data`
fixtures plus the existing device/business relationships, and covers refresh replay,
concurrency, logout, password/account changes, queue integrity, cache loss, and
fail-closed behavior during Redis outages, switching devices within a business,
cross-business rejection, mixed offline batches, and worker business checks.

### Legacy device access download

`POST /Synchro/synchronizeDeviceAccess` (also
`/school_bus_cloud/Synchro/synchronizeDeviceAccess`) ports Cloud's JSON device
reference-data download. It is separate from `Synchro/synchronizeAccess` event
upload and the sync API's SQL/file download. It uses Driver API's existing Bearer
access token and active-session authentication; it does not add Cloud's shared
Basic authentication to Driver API.

```json
{"ReaxiumParameters":{"ReaxiumDevice":{"device_id":935,"device_token":"push-registration-token","last_sync":"2026-11-28 10:00:00"}}}
```

`device_id` and `device_token` must be present and non-null. The Cloud required-field
SQL-pattern checks are retained. `last_sync` is optional and only filters user and
access-credential timestamps (inclusive `>=`); routes and other reference data
remain complete. Raw JSON with legacy form content headers is accepted. Business
failures retain HTTP 200 and the `ReaxiumResponse` code/message/object envelope;
authentication failures retain Driver API's HTTP 401 behavior.

The device must be active, have business relationships, and be configured. The
response includes `deviceBusinessOwner`, `busNumberRelation`, `deviceAccessData`,
`deviceRoutesInfo`, `deviceConfigurations`, `seatingChart`, `dictionaries`,
`activities`, `places`, and UTC `sync_date`, inside `object[0].deviceData`. Manually
joined access-data fields retain Cake 4's nested SQL aliases. Active access/user
filters, user types 1/2/4/7, and exclusion of access type 6 follow Cloud. Existing
credential fields, including the legacy password fields, remain in this protected
response and must not be logged. The fixed configuration values are copied from
Cloud's current `DeviceConfigParameters(1)` helper.

Writes deliberately remain nontransactional: the device push token is updated
before reads, and device sync status is updated before the seating-chart lookup.
A later failure does not roll these writes back. Activities/places read failures
produce empty arrays; other query failures fail the request. No websocket event,
queue publication, or `device_activity` mutation is introduced.

Validation tests: `cargo test -p device-api --lib device_sync`. Database coverage
requires a **dedicated disposable empty schema** (the fixture creates its tables):

```sh
DEVICE_SYNC_TEST_DATABASE_URL=mysql://test:test@127.0.0.1:3306/sync_parity \
  cargo test -p device-api --lib device_sync::database_tests -- --ignored
```

The fixture tests full/incremental filters, nested datasets, optional-data failure,
status insertion, and committed writes after mandatory-query failures. These are
synthetic database tests, not a replay against a deployed Cloud instance.

### Offline event upload

`POST /Synchro/synchronizeAccess` and
`/school_bus_cloud/Synchro/synchronizeAccess` replay Cloud's offline event backup.
Both use existing Driver API Bearer/session authentication and accept raw JSON
under `ReaxiumParameters.ReaxiumDevice`, including legacy form content headers.

```json
{"ReaxiumParameters":{"ReaxiumDevice":{"device_id":935,"accessBulkObject":[],"anonymousAccessBulkObject":[],"deviceTrafficBulkObject":[]}}}
```

The device must exist, be active, and be configured. Cloud's empty explicit
required-field list is retained: missing `device_id` returns code 3 with
`Undefined index: device_id`, rather than adding a new required-field error.
Missing/null batches are omitted from the results. Supplied empty batches are
acknowledged. Records are processed in passenger, anonymous, then device-traffic
order; each supplied batch gets `bulk_name`/`bulk_status` in the response.

- `accessBulkObject`: `userId`, `deviceId`, `accessType` (`IN`/`OUT`), `accessDate`
  (Unix milliseconds), `userAccessType` (`BIOMETRIC`/`RFID`/`DocumentID`), `traceId`.
  Optional route, stop, bus, coordinates and access-situation fields retain Cloud
  defaults. The whole batch is transactional. Duplicates match user/date/trace/type;
  absent credentials skip the record. Credential lookup deliberately has no new
  active-status/device/business restriction. Each record's device ID is retained.
- `anonymousAccessBulkObject`: `anonymousAccessID`, `deviceId`, `routeId`, `stopId`,
  `rfidNumber`, `trafficType`, `traceId`, `busInfo`, `accessDate`, and optional
  coordinates. Records are independent: a failed record is logged and skipped,
  and does not fail the batch. There is no additional anonymous deduplication.
  Assigned bus comes from the route's most recently updated bus relationship.
- `deviceTrafficBulkObject`: `jobRecordId`, `traceId`, `userId`, `routeId`, `stopId`,
  `trafficTypeId`, `busInfo`, `deviceTrafficDate`, plus optional coordinates and
  `traffic_situation_id`. The whole batch is transactional and uses the top-level
  device ID. Existing job IDs are skipped globally before reading other fields.
  Further trace/type checks preserve Cloud's route/stop-event behavior, including
  its historical `stop_id` versus `id_stop` lookup discrepancy. No stronger
  deduplication or stricter up-front record validation is introduced.

All event dates convert milliseconds to New York local time, truncating to whole
seconds. Stop identity is stamped at insertion (passenger distance stop preferred).
Route start/end/interruption events attempt existing Vision UDP delivery after
insertion, inside the transaction. Delivery failures do not fail the batch, and a
packet already sent cannot be undone if a later record causes rollback. No live
route transitions, dashboard websocket notifications, alert inserts, device-activity
changes, or last-sync timestamp changes are performed by this replay.

The outer response remains HTTP 200/code 0 after batch processing even if batches
fail. Inspect every `bulk_status`; `successful` is not a per-record acceptance
count, particularly for anonymous records and skipped duplicates/credentials.
There is no transaction across all batches. Invalid authentication still returns
HTTP 401, and device/request failures use the Cloud error envelope.

Upload tests use a separate **dedicated disposable empty schema**:

```sh
DEVICE_SYNC_UPLOAD_TEST_DATABASE_URL=mysql://test:test@127.0.0.1:3306/sync_upload_parity \
  cargo test -p device-api --lib device_sync::upload -- --include-ignored
```

### Device configuration download

`POST /ReaXiumDevice/downloadDeviceConfiguration` and
`/school_bus_cloud/ReaXiumDevice/downloadDeviceConfiguration` port Cloud's device
configuration flow. They use existing Driver API Bearer/session authentication.
There is no `/api` prefix. ReaxiumDevice's routing is not changed by adding this
endpoint. A request example is in
`run-and-install/json/download-device-configuration.example.json`:

```json
{"ReaxiumParameters":{"ReaXiumDevice":{"device_id":935,"device_imei":"ACTUAL_DEVICE_SERIAL"}}}
```

The namespace is case-sensitive `ReaXiumDevice`. Cloud's presence/non-null checks
and SQL-pattern validation are retained, without adding positive-ID or nonempty
IMEI rules. Its current validation-result bug is also retained: the controller
checks its unchanged default response instead of the validation result, so initial
validation failures (including malformed JSON, missing fields, and wrong
namespaces) produce HTTP 200/code 3, `Undefined index: device_id`, with an empty
object array. Raw JSON under legacy form content headers is accepted.

A matching `reaxium_device` ID/serial pair must have `status_id=1`; otherwise the
response is HTTP 200/code 3, `Device is not allowed to be configured`. Already
configured devices are accepted. The service sets `configured=1` for that ID and
serial, does not inspect affected rows, then re-reads all device columns by ID
alone. Settings are `setting_name`/`setting_value` rows from the physical table
`device_settings_by_business`, always for hardcoded `business_id=1`, regardless
of the device's business or extra request fields. No settings returns code 3,
`Device without settings, cant be configured properly`.

On success the envelope is `ReaxiumResponse` with code 0, message
`SUCCESSFUL REQUEST`, and `object:[{...device columns...,device_settings:[...]}]`.
Database nulls and temporal fields use the same legacy JSON conversion as the
sync download. Failures clear the response object; native database diagnostics
remain driver-specific. There is deliberately no transaction: a settings failure
leaves the earlier configured-flag update committed. No device registration,
serial/push-token update, sync timestamp update, device-activity mutation, or
websocket/queue publication is introduced.

Tests require a **dedicated disposable empty schema** for database coverage:

```sh
DEVICE_CONFIGURATION_TEST_DATABASE_URL=mysql://test:test@127.0.0.1:3306/configuration_parity \
  cargo test -p device-api --lib device_configuration -- --include-ignored
```

The fixtures verify ID/serial/active checks, repeated configuration, hardcoded
business-1 settings, the full device response including JSON/TIMESTAMP fields,
legacy validation errors, and committed updates after missing/failed settings
reads. Trigger-based tests also check the unchecked update result and ID-only
re-read behavior. These are synthetic parity tests, not a replay against deployed
Cloud.

### IMEI-only device configuration

`POST /device/Device/config` and `/school_bus_cloud/device/Device/config` port
Cloud's IMEI-only configuration service, using existing Driver API Bearer/session
authentication. There is no `/api` prefix. Example request:

```json
{"ReaxiumParameters":{"Device":{"device_imei":"ACTUAL_DEVICE_SERIAL"}}}
```

See `run-and-install/json/device-config.example.json`. The case-sensitive
namespace is `Device`; no device ID is required. Shared presence/non-null and
SQL-pattern validation applies only to `device_imei`, without adding nonempty,
positive-ID, business-membership, or unconfigured-only restrictions. Validation
failures preserve their message but return HTTP 200/code 3 with `object:[]`, as
Cloud's catch block does (e.g. `Missing parameter: device_imei`,
`Invalid Json Header`). Raw JSON with legacy form headers is accepted.

The service takes the first active `reaxium_device` matching `device_serial`,
returns `Invalid Data` if none exists, then reads `setting_name`/`setting_value`
from `device_settings_by_business` for hardcoded business 1. Missing settings
return `Device without settings, cant be configured properly` before any update.
It then sets `configured=1` by the selected device ID only, without a transaction,
affected-row check, or re-read. Existing configured devices are accepted. Extra
request IDs, businesses and push tokens are ignored.

Success is HTTP 200, code 0, `SUCCESSFUL REQUEST`, and
`object:[{...original device fields...,device_settings:[...]}]`. All device fields
are returned with the same legacy null/date/JSON conversion as the other device
configuration endpoint. This is the **pre-update snapshot**: a successful first
call may return `configured:0` while the database contains `configured=1`. Update
trigger changes to serial/status/timestamps likewise do not alter that snapshot.
This ordering intentionally differs from `ReaXiumDevice/downloadDeviceConfiguration`,
which updates before settings are loaded and re-reads the device afterward.
Native database errors retain code 3 and driver-specific diagnostic text. Device
status timestamps, device activity, queues and websocket notifications are not
changed. ReaxiumDevice routing is not modified by exposing this endpoint.

Database tests require a **dedicated disposable empty schema**:

```sh
DEVICE_IMEI_CONFIG_TEST_DATABASE_URL=mysql://test:test@127.0.0.1:3306/imei_config_parity \
  cargo test -p device-api --lib device_configuration::imei_tests -- --include-ignored
```

Coverage includes active IMEI lookup, validation/error envelopes, settings-before-
update failures, the pre-update response, repeated calls, duplicate serials,
unchecked updates, and trigger-modified database state. Fixtures are synthetic;
they do not constitute a replay against deployed Cloud.

### Offline device locations

`POST /device/DeviceStatus/reportOffLineDeviceLocations` (also under
`/school_bus_cloud`) uses the existing Driver API Bearer/session authentication.
Send `ReaxiumParameters.DeviceStatus` with `device_imei`, `user_id`, and `locations`.
Each selected location supplies `latitude`, `longitude`, `speed`, `bearing`,
`accuracy`, `lag_time`, `is_simulated`, and `location_date`.

Cloud compatibility: only the last array element is inserted into `device_location`,
with `is_reported_in_bulk=1`, using the active device found by serial. Earlier
locations are ignored. Retries insert again. No status/activity updates or websocket
notifications occur. No additional user/business ownership check is introduced.
Success is HTTP 200 with `ReaxiumResponse` code 0, message `SUCCESSFUL REQUEST`,
and object `[]`; handler validation/database errors use code 3 and object `[]`.
Authentication failures retain Driver API HTTP 401 behavior.

The SQL insert surfaces database errors. CakePHP's non-throwing `saveMany(false)`
branch has no direct SQL equivalent; exact ORM marshalling/coercion and runtime-specific
PHP malformed-input messages are not guaranteed identical. No Cloud database schema
changes or new tables are required.

Tests: `cargo test -p device-api offline_locations`. The ignored MySQL test requires
an empty disposable schema via `OFFLINE_LOCATION_TEST_DATABASE_URL` and
`--include-ignored`; it creates its own fixture tables.

### Student route/stop assignments

`POST /device/Users/getStudentRouteStopAssignments` and its `/school_bus_cloud`
alias use the existing Driver API Bearer/session authentication. Request:
`ReaxiumParameters.Users.user_id` (see the JSON example in `run-and-install/json`).
Cloud's envelope/required-field/SQL-pattern validation codes are retained; PHP-empty
IDs return code 2, `user_id is required`. No positive-ID, student-role, business,
device-ownership, or route-status filter is added.

Read-only queries join `route_users` to `routes`, then `stops_users` to `stops`
for each assigned route, with a left join to `routes_stops_relationship` ordered by
`order_stop`. Only `in_out=2` goes into `out_stops`; other values go into `in_stops`.
`assigned_stops` is deduplicated globally by stop ID; runs and per-route stop lists
retain duplicates. Stops without a matching route assignment are not included.
Null display names/numbers become empty strings. There is no explicit route ordering.

HTTP 200 success returns code 0, `SUCCESSFUL REQUEST`, and one object containing
`user_id`, `assigned_runs`, `assigned_stops`, and `route_assignments`. Users with
no matching routes (including nonexistent users) succeed with empty lists.
Database errors return code 3 and an empty object array. No writes, websocket,
queue, or activity effects occur. Existing Driver API authentication errors remain
HTTP 401; Cloud's authentication/session implementation is not copied.

Run `cargo test -p device-api student_assignments`. The ignored MySQL test needs
a dedicated empty schema in `STUDENT_ASSIGNMENTS_TEST_DATABASE_URL`; it creates
fixture tables and can be run with `--include-ignored`.

### Limited route downloads

`POST /device/Device/downloadLimitedRoutes` (also under `/school_bus_cloud`)
uses existing Driver API Bearer/session authentication. Send
`ReaxiumParameters.Device` with `business_id`, `route_filter`, `deviceId`, `limit`.
All four fields are required. Cloud's unchecked builder result is preserved:
validation errors become code 3, `Route filter is not provided in the request`.
The PHP-style integer limit must be positive; no maximum is added.

Only active routes associated with the business are selected. Case-insensitive
substring number matches take priority; name matches are used only when there
are no number matches. Results are ordered by last_update descending and limited.
Responses include route details, ordered stops, stop business metadata, assignment
rows, duplicated route-level user summaries, and either one turn-by-turn record
in an array or null. Unassociated stops remain through the left business join.
No matches return code 3, `No route information found for the given filter`.
Handler errors use HTTP 200 with code 3 and object []; success uses code 0,
`SUCCESSFUL REQUEST`, and an array of routes. SQL error wording may differ from PHP.

`deviceId` is accepted but unused, matching Cloud. This endpoint performs no device
check, device-route association, database writes, queue publication, or websocket
notification. Authentication retains Driver API's HTTP 401 behavior.

Run `cargo test -p device-api limited_routes`; the ignored integration test requires
an empty dedicated schema via `LIMITED_ROUTES_TEST_DATABASE_URL` and
`--include-ignored`. It creates synthetic fixture tables.

### Associate downloaded routes to a device

`POST /device/Device/associateRoutesToDevice` and its `/school_bus_cloud` alias
use existing Driver API Bearer/session authentication. Send
`ReaxiumParameters.Device` with `deviceId` and a nonempty `routeIds` array.
Cloud's unchecked validation result is preserved: builder errors become code 3,
`Valid deviceId is required`. A nonpositive integer device ID produces that same
error; invalid/empty routeIds produce `routeIds must be a non-empty array`.
IDs use PHP-style integer casts, and nonpositive route IDs are silently skipped.

For each positive route ID, active-route start/end times are loaded, with missing
or null values defaulted to `00:00:00`. The first matching device_routes record is
updated by primary key, or a new record is inserted with session_uid=0. Existing
session_uid values and unrelated associations are preserved. last_update uses UTC,
matching Cloud bootstrap. Missing/inactive routes still get default-time association
attempts. There is no device/business ownership check, batch transaction, deletion,
deduplication, or websocket/queue publication. Repeated IDs are processed again;
concurrent requests have Cloud's same duplicate-insert race. Earlier saves remain
when a later database exception occurs.

HTTP 200 success uses code 0, `SUCCESSFUL REQUEST`, and object
`[{"message":"Routes associated to device successfully"}]`. Handler errors use
code 3, exception message, and object []. Requests containing only skipped IDs
succeed. Authentication retains Driver API HTTP 401. SQL errors are surfaced;
CakePHP's non-throwing ORM save(false) branch and runtime-specific error text have
no exact SQL equivalent. No schema migration is needed.

Tests: `cargo test -p device-api device_route_associations`; the ignored MySQL
test requires a dedicated empty `ROUTE_ASSOCIATIONS_TEST_DATABASE_URL` schema and
`--include-ignored`. It creates synthetic fixture tables.

### Route information by device and route ID

`POST /Routes/getRouteInformationById` and `/school_bus_cloud/Routes/getRouteInformationById`
use existing Driver API Bearer/session authentication. Send
`ReaxiumParameters.Routes` with `id_route` and `device_id`. Cloud's shared envelope,
required-field, and SQL-pattern checks retain their response codes/messages;
no positive-ID check is added. No `/api` prefix is used.

The first device_routes association with an active matching route supplies the
route's details and association start/end times. No separate active-device or
business-ownership check is added. Active route groups and associated stops are
included. Stops have no explicit ordering or active-status filter; stop_type_id
comes from the stop_type association. Each stop has the first associated business
(ID/name), or null. No passengers, stop_time, or navigation data is returned.

Success is HTTP 200, code 0, `SUCCESSFUL REQUEST`, with one route object.
An unassigned/missing/inactive route gives code 3, object [], and
`There is no route information by route id: <id> and device_id: <device>`.
Database errors use code 3 and may have SQLx-specific wording. Authentication
retains Driver API HTTP 401 behavior. No database writes, queue, or websocket
notifications occur. No schema changes are needed.

Run `cargo test -p device-api route_information`. Its ignored MySQL test requires
an empty dedicated `ROUTE_INFORMATION_TEST_DATABASE_URL` schema and
`--include-ignored`; it creates synthetic fixture tables.

### Student guardian contacts

`POST /device/Users/getStudentGuardianContact` and its `/school_bus_cloud` alias
use existing Driver API Bearer/session authentication. Send
`ReaxiumParameters.Users` with `user_id` and `business_id`. Shared JSON, required
non-null-field and SQL-pattern validation responses are preserved. PHP-empty values
return code 2, `user_id and business_id are required`.

The user must have user_type_id=2; no active-student filter is applied. The supplied
business must own the student's business directly or equal it. Business 1 bypasses
the business condition. This matches Cloud's supplied-business scope; no additional
binding to the caller/device is introduced. Out-of-scope/missing/nonstudent users
succeed with an empty guardian list. Ownership is one level, not recursive.

Contacts follow users_relationship -> stakeholders -> active guardian users.
Phones and comma-separated stakeholder types are left-joined; FIND_IN_SET handles
multiple types. Results are ordered by guardian last name and collapsed by guardian
user ID. Names use first_name + first_last_name, trimmed. Distinct nonempty phones
and types are concatenated with comma-space; whole entries are deduplicated
case-insensitively. Missing phone/type becomes an empty string. No guardian IDs,
email, addresses, or other student fields are returned.

HTTP 200 success is code 0, `SUCCESSFUL REQUEST`, and one object containing
`user_id` and `guardians`, whose items have guardian_name, guardian_phone, guardian_type.
Handler exceptions use code 3 and object []; SQLx error wording may differ from PHP.
Existing Driver API authentication retains HTTP 401. This is read-only, with no
activity, audit, queue, or websocket writes. No schema migration is required.

Run `cargo test -p device-api guardian_contacts`; its ignored MySQL test requires
an empty dedicated `GUARDIAN_CONTACTS_TEST_DATABASE_URL` schema and
`--include-ignored`. It creates synthetic fixture tables.

### Worker businesses

`POST /Business/allBusinessWorkers` and its `/school_bus_cloud` alias use existing
Driver API Bearer/session authentication. Send `ReaxiumParameters.Business.business_id`.
As in Cloud, only presence of a non-null ReaxiumParameters envelope is checked:
missing/invalid envelopes return code 1, `Invalid Json Object`; missing nested
fields return code 3, `Internal Server Error, Please contact with the api administrator`.
No shared required-field, SQL-pattern, positive-ID or caller-business checks are added.
A supplied null business_id matches no rows. Query values are bound parameters.

The endpoint returns all business columns for direct worker relationships with
status_id=1, business_master_id=1, and business_type_id=1. The owner need not exist
or be active. No recursive ownership, sorting, deduplication or pagination is applied.
Duplicate relationship rows produce duplicate business records. No matches succeed
with an empty object array. Success is HTTP 200, code 0, `SUCCESSFUL REQUEST`;
database/handler errors use HTTP 200, code 3 and the generic internal-error message.
Authentication retains Driver API HTTP 401. No writes, websocket or queue events,
or schema changes are involved.

Run `cargo test -p device-api business_workers`. The ignored MySQL test requires
an empty dedicated `BUSINESS_WORKERS_TEST_DATABASE_URL` schema and
`--include-ignored`; it creates synthetic fixture tables.

### Change tablet bus assignment

`POST /device/Bus/changeNumber` and `/school_bus_cloud/device/Bus/changeNumber`
use existing Driver API Bearer/session authentication. Send
`ReaxiumParameters.Bus.device_id` and `bus_number`; `user_id`, `old_bus_number`,
and `force` are optional. Shared validation failures retain the message but use
code 3. Only literal JSON boolean true enables force.

Cloud's order is preserved: check the active target bus's first current device
relationship (without status filtering), then the most recent traffic in the last
180 minutes joined to an existing device. Both conflicts block unless forced.
Relationship conflict IDs compare as strings; recent-traffic IDs compare loosely.
If supplied/non-null, user_id must share a business_bus business with the bus;
force does not bypass this and no active-user check is added. The active bus is
looked up again before reassignment. old_bus_number affects logging only in Cloud
and does not affect persistence. No device active/existence/ownership check is added.

If already assigned to the same device after validation, no write occurs. Otherwise
existing target-bus relations are deleted, then requesting-device relations are
deleted, then a new bus_device_relationship is inserted with status_id=1 and
assign_date in America/New_York. No batch transaction is used; deletions survive
later insert exceptions. No device_activity/status/traffic writes or websocket/
queue events occur. No schema changes are needed.

Success is HTTP 200, code 0, `SUCCESSFUL REQUEST`, object []. Handler errors use
HTTP 200, code 3, exception message, object []. Conflict message:
`Bus number is not available as it is currently in use by another tablet. Please contact your supervisor.`
Missing active bus or failed optional business check:
`Bus number does not exist. Please contact your supervisor`.
Existing Driver API authentication retains HTTP 401. SQLx exception wording can
differ from PHP; CakePHP's non-throwing save(false) ORM branch has no exact SQL equivalent.

Run `cargo test -p device-api bus_change`. The ignored MySQL test requires an empty
dedicated `BUS_CHANGE_TEST_DATABASE_URL` schema and `--include-ignored` and creates
synthetic fixture tables. It verifies force behavior, conflicts, optional scope,
retries, reassignment cleanup and partial failure.

### Student notice flag sync

`POST /StudentNoticeFlag/syncForDevice` and its `/school_bus_cloud` alias use
existing Driver API Bearer/session authentication. Send
`ReaxiumParameters.StudentNoticeFlag.business_id`, optionally `since`.
Shared envelope/required-field/SQL-pattern validation errors retain their messages
and return code 3. business_id uses PHP integer conversion, without a positive-ID
or caller/device-business check. since is not separately format-validated.

Without since (or with null), only active flags whose date window contains the
DB CURRENT_DATE inclusively are returned. With any non-null since, only
updated_at > since is applied: inactive, expired, and future flags are included.
Both modes filter by exact business ID and order by updated_at then id ascending.
There is no pagination or device-specific cursor. Success is HTTP 200, code 0,
`SUCCESSFUL REQUEST`, object [{flags: [...], server_time: "YYYY-MM-DD HH:MM:SS"}].
Flags contain id,user_id,business_id,label,start_date,end_date,active,updated_at;
raw SQL date strings are preserved rather than converted to ISO entity dates.
server_time uses PHP Cloud's UTC clock convention. Empty results succeed.
Handler exceptions return code 3 and object []; SQLx error wording may differ.
Existing Driver API authentication retains HTTP 401.

This endpoint performs no writes, audit/activity updates, queue or websocket events,
or migrations. The existing student_notice_flag table must be available. It does
not generate expiry updates or deletion tombstones; tablets must evaluate dates
or perform full syncs to handle time-only expiry.

Run `cargo test -p device-api student_notice_flags`. The ignored MySQL test requires
an empty dedicated `NOTICE_FLAGS_TEST_DATABASE_URL` schema and `--include-ignored`;
it creates synthetic fixture data and verifies both modes, boundaries, ordering,
isolation by business, raw dates, server time and read-only behavior.

### User creation

`POST /Users/createUser` and `/school_bus_cloud/Users/createUser` use existing
Driver API Bearer/session authentication. The authenticated user stamps session_uid.
Cloud's nested payload is retained: `ReaxiumParameters.Users.Users` holds the user;
optional sibling collections include Students, Driver, Buses, RouteGroups,
Relationship, PhoneNumbers and Address. Students require Routes and Stops arrays,
even when empty. An example is in `run-and-install/json/create-user.example.json`.
The Cloud builder has an empty required-field list; missing fields can fail later.

Nonstudent/nondriver nonempty emails are checked globally, with code 99 on duplicates.
Drivers and stakeholders selected under worker businesses are reassigned to the
first owner business; missing business/owner gives `Selected school has no county`.
The local user graph is saved transactionally. Blank document IDs use business-name
initials, user-type prefixes and business_sequences. Existing IDs follow entity
save semantics. Schema metadata filters SQL columns; identifiers never originate
from request text, and values are bound. Metadata is read only, with no migrations.
User, student, route and stop entities stamp session_uid. Optional relationships
and student department associations follow the Cloud helper ordering. Empty route/
stop arrays remove assignments. Document access type 4 is maintained for types
1,2,3,4,5,7,8. Phone and new-address responses intentionally remain null even when
records were saved, matching the PHP wrappers' missing return statements.

Nonstudents with email can receive activation-token records; old token expiry and
login-email changes are processed. The actual Cloud welcome-email send is commented
out, so this endpoint sends no email. Type 8 performs the utility POST after local
commit, using Cloud's host/prospect URL selection and Reaxium-domain/central-origin
restriction. CENTRAL_REAXIUM_URL supplies the optional trusted origin. The utility
response replaces the local user object. A remote failure can therefore return an
error after local data has committed. Tablets' existing Cloud login/routing is not
changed by registering this endpoint.

Success: HTTP 200, code 0, `SUCCESSFUL REQUEST`, object [saved user/utility result].
Duplicate email: code 99, `Email user already exists in the system, please use another`.
Database errors in the graph map broadly to `The ID can't be repeated. The ID already exist`;
other graph failures map to `Please define a StudentID`. Handler errors have code 3
and object []; initial shared validation responses are retained. Authentication
retains Driver API HTTP 401. No websocket/queue publication is introduced.

Compatibility tests use synthetic MySQL fixtures, not a comparison against a live
Cloud deployment. CakePHP-specific marshalling, virtual properties and nonthrowing
ORM save(false) cases can differ from SQL persistence; validate production payloads
and schema before switching callers. The type-8 test verifies committed local data
on rejected remote URL without calling an external service.

Run `cargo test -p device-api user_creation`. The ignored integration test requires
a dedicated empty USER_CREATION_TEST_DATABASE_URL schema and --include-ignored.
It creates fixture tables and covers student/driver graphs, contact persistence,
business rewriting, email collision, document sequence rollback, duplicate IDs,
activation tokens, and post-commit type-8 failure.

### Guardian/stakeholder user creation

`POST /Users/createStakeholderUser` and its `/school_bus_cloud` alias use existing
Driver API Bearer/session authentication. The nested payload is
ReaxiumParameters.Users.Users plus Relationship and optional contact collections.
The standard envelope validation has an empty required-field list, matching Cloud.
Global email uniqueness and driver/guardian worker-to-owner business rewriting
reuse createUser's rules. No user_type_id=3 restriction is added.

One outer transaction covers the base user graph, stakeholder profile, replacement
cleanup and child links. The base graph disables welcome/activation processing;
no activation token or email is created by this endpoint. With a supplied
Users.stakeholder_id, all links referencing that ID are removed and profiles of
the saved user are deleted, then a new profile is created. No ownership check is
added to that cleanup. First relationship entry selects ID/document mode.
Direct user_id mode does not check existence, student type, activity or business;
each row copies contact_type/contact_role into stakeholder_type_id and
stakeholder_rol_type_id. Empty/unrecognized lists fail with
`The Contact cannot be registered since the Student ID(s) do not exist in the database.`

Legacy document-mode failures are intentionally retained. For guardian type 3 the
base helper reads missing user_id and returns null, producing an offset-on-null
error in the wrapper. Other user types can reach the document lookup, which returns
only user_id/document_id and then attempts to read missing contact_type/contact_role.
No repair or stricter relationship validation is introduced. Failures roll back
all local changes, including profile replacement and document sequences.

Success is HTTP 200, code 0, SUCCESSFUL REQUEST, object [saved user with Relationship].
Email collision is code 99 and retains the validated request in object, as in Cloud; other handler exceptions are code 3 and object [].
Initial validation responses and existing Driver API HTTP 401 are preserved.
No type-8 utility call, websocket/queue publication, or schema migration is added.
The createUser compatibility limitations for Cake marshalling/save(false) and
SQLx-specific database error text also apply here.

Run `cargo test -p device-api stakeholder`. The ignored MySQL test needs an empty
dedicated STAKEHOLDER_CREATION_TEST_DATABASE_URL schema and --include-ignored;
it creates synthetic tables. It verifies guardian creation, child links, replacement,
rollback, no activation tokens, email collision and the document-mode failure paths.

### Password recovery email

`POST /RecoveryPassword/sendEmailRecoverPass` and its `/school_bus_cloud` alias use
existing Driver API Bearer/session authentication. Send
`ReaxiumParameters.RecoveryPassword.email`. Shared validation messages use string
code "1". No additional email-format, caller-business or account-owner check is added.
The first active email match must have type 1,3,4,5,8 and an access_type_id=1 record;
the access record's status/password are not checked. Expected business rejections
retain Cloud's empty-string code and object [], with the original messages.

The service generates a unique active 10-character alphanumeric token in
security_tokens. If no tokens were created today (America/New_York calendar date),
older active tokens globally are marked deleted. A new active token is inserted;
previous current-day tokens are not revoked. No transaction wraps cleanup, insert
and email. No password changes, websocket/queue events, or schema migration occur.
Caught exceptions use numeric code 13 and object []; SQLx wording may differ from PHP.
The Cake save(false) branch has no exact direct-SQL equivalent.

Configure ANNOUNCEMENTS_URL (including trailing slash), ANNOUNCEMENTS_USERNAME,
ANNOUNCEMENTS_PASSWORD, CLIENT_NAME and PASSWORD_GENERATION with the same values as
Cloud. Local Compose passes these through; the Vault entrypoint allows these exact
keys. A POST to ANNOUNCEMENTS_URL + api/email/send uses Basic auth, client-name,
application-name=SchoolBus Legacy, User-Agent=ReaxiumAPI/1.0 and Cloud's nested
EmailService envelope. Template is recovery_password_email, application ID 7, subject
New Password For Reaxium. Params contain full name, login name, token, reset-page URL.
Payloads/tokens/passwords are not logged. The reset token is not returned to callers.

Cloud's success semantics are retained: HTTP 200, code 0, Successfully Sent Email,
object [] after token creation, even if the email service returns an error or cannot
be reached. Transport failure or missing transport configuration leaves the saved
token in place; success does not prove email delivery. Existing Driver API auth
retains HTTP 401, rather than copying Cloud's shared authentication implementation.

Run `cargo test -p device-api password_recovery`. The ignored integration test needs
an empty dedicated PASSWORD_RECOVERY_TEST_DATABASE_URL schema and --include-ignored.
It creates synthetic fixtures and uses only a local mock mail service. It checks
account rules, inactive access acceptance, token persistence/cleanup, repeated
requests, email headers/body, failed delivery, and missing transport configuration.

### Validate a user login on a device

`POST /UserAccess/validateAccessInDevice` and its `/school_bus_cloud` alias use
existing Driver API Bearer/session authentication for API access, independently of
the login credentials being validated. This endpoint does not issue or refresh a
session token, change attendance, or update device status/activity. App routing to
Cloud is not changed by adding this route.

Send ReaxiumParameters.UserAccess with access_type_id and device_serial. Type 1
requires username/password and uses bcrypt password verification; type 3 requires
card_code; type 4 requires document_id and loads only driver users. Unsupported
biometric access (type 2), unknown types, malformed JSON, and missing fields return
HTTP 400. Unknown credentials, incorrect passwords, disallowed roles, missing
users/devices, and device business restrictions return HTTP 403. Access failures
preserve code 3/object []; missing devices report `Invalid Access, device not found`.
Unexpected server/database failures return HTTP 500 with code 3/object [] and a
generic `Internal server error` message. Both URL aliases use these HTTP statuses.

Credential queries select the first matching record without access-type or status
filters. User/device active status is not checked. Allowed roles are 1,4,5,7,8,9,10,13.
At least one device_business business must equal the user's business_id; no owner/
worker expansion is applied. No businesses gives `Invalid Access, the device dont
have any business configuration`; a mismatch gives `Invalid Access, there is no
business relation between the device and the user`. Other roles give Insufficient
Privileges. There are no DB writes, websocket or queue events, or schema changes.

Success is code 0, SUCCESSFUL REQUEST, object [{user: ...}]. The full user includes
status, user_type, business, phone_numbers and address (with _joinData), stakeholder
helper results and credentials. Document mode omits phones, addresses and stakeholder
helper results. The credentials record is returned as in Cloud, including its legacy
fields; credential payloads are not logged. Driver API auth failures retain HTTP 401.
Legacy text columns with binary collations (for example invitation_code using
latin1_bin) decode as UTF-8 text using the connection result character set,
including non-ASCII text; NULL remains null. No schema/collation migration is needed.
Tests use bcrypt hashes; other PHP password-hash algorithms and exact Cake ORM
serialization for production schema variants are not verified.

Run `cargo test -p device-api device_login`. The ignored integration test requires
an empty dedicated DEVICE_LOGIN_TEST_DATABASE_URL schema and --include-ignored.
Synthetic fixtures cover password/RFID/document success, inactive records, nested
contacts and join data, allowed roles, invalid credentials, mismatched businesses,
missing device/user, and unsupported biometric access.

### Device user search

`POST /Users/allUsersWithFilterForDevice` and its `/school_bus_cloud` alias use
existing Driver API Bearer/session authentication. Send ReaxiumParameters.Users
with required filter and optional business_id, business_master_id, use_type_in_session
(the spelling is intentional). Initial shared validation responses are retained.
An empty filter is accepted; LIKE wildcards are not escaped. The search compares
UPPER(CONCAT(first_name,' ',first_last_name)) and document_id by substring; null name
components preserve SQL CONCAT null behavior. It does not search email/login/RFID.

All results have Users.status_id=1. Supplied business_id loosely equal to 1 searches
all businesses, ignoring master/session-type values. Otherwise use_type_in_session
loosely equal to 1 filters only by business_master_id. Remaining requests filter
by the supplied business and its direct worker businesses plus business_master_id.
No recursive ownership, business-status filter, user-type filter, pagination,
limit, or binding of the claimed scope/role to the caller is introduced.
Missing master IDs retain Cloud's legacy equality-to-NULL behavior (no matches).
Missing/empty business in normal scope retains the helper's invalid-SQL failure.

Rows are ordered by first_name then first_last_name ascending. The full user record
and nested user_type/business entities are returned. Missing associations are null.
Success: HTTP 200, code 0, SUCCESSFUL REQUEST, object [users...]. No matches:
HTTP 200, code 3, No Users found, object []. Other exceptions use code 3 and object [];
SQLx-specific database error wording can differ. Existing Driver API authentication
retains HTTP 401; Cloud session middleware is not copied. No writes, websocket,
queue, token issuance, or schema migrations occur.

Run `cargo test -p device-api device_user_search`. Its ignored MySQL test requires
an empty dedicated DEVICE_USER_SEARCH_TEST_DATABASE_URL schema and --include-ignored.
Synthetic fixtures verify scope branches, active filtering, ordering, direct-only
ownership, missing/null associations, broad searches, SQL dates and empty results.

### Preparing asset storage during deployment

Full-stack deployments automatically source `ci_cd/prepare-assets.sh` before pulling
images or changing running workloads. It exports the three required bind-mount paths,
using Cloud's existing host layout by default:

- USER_PICTURE_HOST_PATH=/var/www/html/assets/reaxium_user_images
- REFERRAL_PHOTO_HOST_PATH=/var/www/html/assets/referral_photos
- INSPECTION_PHOTO_HOST_PATH=/var/www/html/assets/inspection_photos

Export absolute overrides before running deploy.sh when storage is mounted elsewhere.
The script creates missing directories and grants container UID 65532 rwX access to
existing photos and default ACL access for new files. Existing ownership and files
are preserved. It does not use chmod 777 or change the Cloud web user's ownership.
The host needs `setfacl` (Ubuntu package `acl`) and the deploy account needs ownership
permissions or passwordless sudo for the asset directories. A failure stops deployment
before dependency/API image updates. It can also be run directly:

```bash
bash ci_cd/prepare-assets.sh
```

In a multi-node Swarm, run preparation on every node hosting API replicas and use
storage shared with the assets server. App-only image updates preserve existing
mounts; select FULL_STACK in Jenkins when first applying these asset mounts.
No additional Jenkins step or runtime Vault key is needed for the default paths:
Jenkins already invokes deploy.sh, which exports them in its own shell.

## Standalone WebSocket dispatcher

The independent Rust dispatcher lives in [driver-ws-dispacher/](driver-ws-dispacher/README.md).
Its Jenkins jobs use `driver-ws-dispacher/ci_cd/JenkinsfileBuild` and
`driver-ws-dispacher/ci_cd/JenkinsfileDeploy`; see
[deployment setup](driver-ws-dispacher/ci_cd/README.md). It has its own Cargo workspace,
Docker build and runtime configuration. The API image excludes this directory.

### Jenkins source branch selection

Both API jobs and both dispatcher jobs now expose `BRANCH` (default `develop`).
Build jobs commit/push their own VERSION update to that source branch; deployment
jobs use it for source/configuration and the LATEST version lookup. Enter a plain
branch name, such as `YA-DRIVER-WS-DISPACHER` or `feature/example`.

The Jenkins job's SCM **Branch Specifier** separately selects the Jenkinsfile
before the pipeline can run. An "Unable to find ... JenkinsfileBuild from git"
error is fixed by choosing a branch that contains that file, not by adding a
runtime parameter alone. The dispatcher Jenkinsfiles are currently on
`YA-DRIVER-WS-DISPACHER`; use `*/YA-DRIVER-WS-DISPACHER` in the SCM field until
merged into develop, and use that plain branch name as the dispatcher BRANCH
parameter. Push the modified Jenkinsfiles before expecting the new parameter to
appear. See the dispatcher [job setup](driver-ws-dispacher/ci_cd/README.md).


### Password recovery before login (AUT-19)

`POST /RecoveryPassword/sendEmailRecoverPass` and its `/school_bus_cloud` alias
accept the existing shared API Basic credentials before a driver session exists.
Vault keys are `REAXIUM_API_USER` / `REAXIUM_API_PASSWORD`; the existing
`REAXIUM_API_BASIC_AUTH_USERNAME` / `REAXIUM_API_BASIC_AUTH_PASSWORD` names are
also accepted. `REAXIUM_API_PASSWORD_PREVIOUS` supports rotation. The deployment
entrypoint exports these keys, and local Compose forwards them from `.env`.
Incorrect Basic credentials return HTTP 403 with the existing `Invalid Authentication`
JSON envelope. Missing authentication or invalid Bearer tokens return HTTP 401. Existing Bearer/session
validation remains available on these endpoints. Basic authentication is not
accepted on driver login, token issuance, or other protected endpoints.
This exception requests the existing recovery email; it does not issue a driver
token or authorize a password change without the existing recovery link.

### JSON request size

JSON requests accept up to 16 MiB (16,777,216 bytes), matching the current
ReaxiumCloud deployment's `LimitRequestBody` and `post_max_size = 16M`.
The authentication middleware uses the same limit before adding signed queue
context. Endpoint-specific photo/file limits remain in effect.

JWT access-token validation allows 60 seconds of clock skew for expiry and future
issuance/not-before timestamps. Token lifetime remains 900 seconds.

## Employee attendance save

`POST /employee_attendance/EmployeeAttendance/save` and `/EmployeeAttendance/save`
(also with the `/school_bus_cloud` prefix) port Cloud's employee attendance saving
flow. Use the existing Driver API JWT bearer session. The body is raw JSON:

```json
{"ReaxiumParameters":{"EmployeeAttendance":[{"user_id":10,"device_id":200,"access_type_id":4,"latitude":"28.0","longitude":"-80.0","datetime":"2026-01-15 08:00:00","traffic_type_id":1,"attendance_type":"ROUTE"}]}}
```

Records are grouped in first-seen user/day order, then sorted by raw datetime
within each day. Duplicate detection uses user, original datetime and device;
existing database duplicates include only status 1 records. Clock-in with a pending
clock-in, clock-out without one, or an overlapping clock-out is saved as status 3
with the same Cloud reason. Other records receive status 1. Business ID comes from
the active user, falling back to 1 when absent or lookup fails. System-generated
is always false. Each valid record immediately calls the existing database
`sp_recalculate_attendance_blocks(user_id,date)` procedure. That procedure and the
`users`, `employee_attendance`, and `employee_attendance_block_time` tables must
already be installed; this endpoint does not install or replace them.

Responses use HTTP 200 with `ReaxiumResponse.code = 0`, message
`SUCCESSFUL REQUEST`, and one result object containing `saved_count`,
`invalid_records`, `duplicates_filtered`, `users_processed`, `processing_details`,
`duration_seconds`, and `success`. Processing/validation errors use code 3 with an
empty object array. Authentication uses Driver API's existing HTTP 401/503 policy.
Processing is synchronous; no RabbitMQ, broadcast, or whole-batch transaction is
added. Previously saved records remain if a later record or recalculation fails.

Compatibility details: Cloud validates required fields only on record zero;
`attendance_type` is accessed at mapping time. Its DAO catches database insert
errors and returns false, which its saving logic ignores. This port preserves
that behavior, including potentially counting a failed insert as saved. Database
write errors are logged. This is a known legacy limitation, not a persistence
acknowledgement guarantee. Device timestamps use SQL/ISO date formats in UTC;
unparseable date strings retain the epoch fallback. Arbitrary PHP `strtotime`
relative-language expressions are not part of the device timestamp contract.

Validation:

```sh
cargo test --locked --lib employee_attendance
EMPLOYEE_ATTENDANCE_TEST_DATABASE_URL=mysql://user:password@localhost/employee_attendance_test \
cargo test --locked --lib employee_attendance -- --include-ignored
```

Use a dedicated empty test schema. The database test installs a test-only
recalculation procedure to exercise sequential state changes; production calls
Cloud's actual existing procedure unchanged. ReaxiumDevice routing is not changed.

## Referral services from ReaxiumDevice

The following synchronous JSON endpoints port the Cloud referral controller:

| POST endpoint | Required `ReaxiumParameters.Referral` fields |
|---|---|
| `/Referral/save` | `business_id`, `submitter_user_id` |
| `/Referral/edit` | `referral_id`, `submitter_user_id` |
| `/Referral/listForDriver` | `submitter_user_id` |
| `/Referral/detail` | `referral_id`, `requester_user_id`, `requester_role` |
| `/Referral/listBehaviorItems` | `business_id` |

Each also accepts the `/school_bus_cloud` prefix. They use the existing Driver
API bearer-session authentication. Raw JSON is accepted regardless of the
Content-Type header, matching Cloud. Successful results are HTTP 200 with
`{"ReaxiumResponse":{"code":0,"message":"SUCCESSFUL REQUEST","object":[...]}}`.
Validation/business/database failures use HTTP 200/code 3, the error message,
and an empty object array. Authentication retains Driver API's HTTP 401/503 policy.
The shared 16 MiB request limit applies.

`save` creates a referral or updates an existing `(device_id, local_id)` pair.
The update replaces students and behaviors while keeping existing photos.
Students accept IDs or `{user_id: ...}` objects; behavior selections accept IDs
or `{id: ...}` objects. Nonpositive IDs are skipped. Unknown behavior IDs are
skipped, with no additional business/active restriction. Duplicate input IDs are
not silently deduplicated. `photo_urls` are inserted; `photo_local_paths` are
ignored. Parent and child writes share a transaction. New referrals use the
existing schema's `management_unread = 1` default; resync does not reset it.
Cloud's management notification hook logs creation only; no new external message
or push notification is introduced.

`edit` checks the supplied submitter against the referral owner and rejects
Closed referrals. It replaces editable scalars/students/behaviors, forces
Modified status, sets `management_unread = 1`, and leaves `driver_last_seen_at`
unchanged. A status-history row is added unless already Modified. Removed photo
IDs are scoped to the referral; safe filename-only asset paths are unlinked
best-effort using `REFERRAL_PHOTO_FOLDER_FULL_PATH`, as in Cloud. A later SQL
rollback cannot restore an already-unlinked file, also matching Cloud.

`listForDriver` restricts rows to the supplied submitter. Page starts at 1;
page size defaults to 10 and is bounded to 1–200. Optional `status`,
`incident_from`, and `incident_to` filters retain Cloud semantics, including
full-day bounds for leading YYYY-MM-DD dates. Without an explicit range, the
list includes submissions from the last 30 days plus older non-Closed referrals.
Rows include counts, submitter name, and the last driver-visible comment date.

`detail` preserves Cloud's request-role behavior: case-insensitive `driver`
requests require matching ownership and hide internal comments; other requester
roles retain Cloud's full comment visibility. Students, behaviors, usable photos,
comments, and status history are enriched with the same names and fields. Photo
URLs reuse `ASSETS_SERVER_FOLDER`; tablet-local photo placeholders are omitted.
`listBehaviorItems` filters by business and active status unless `include_inactive`
is PHP-truthy, then sorts by `sort_order` and ID. Temporal fields retain raw SQL
strings rather than Cake entity ISO formatting.

The existing `referral`, `referral_student`, `referral_behavior_item`,
`referral_behavior_selection`, `referral_photo`, `referral_comment`,
`referral_status_history`, and `users` schema must be installed. No migration or
ReaxiumDevice routing change is made. Existing photo upload and student-notice
sync endpoints are unchanged.

Tests:

```sh
cargo test --locked --lib referrals
REFERRAL_SERVICES_TEST_DATABASE_URL=mysql://user:password@localhost/referral_services_test \
cargo test --locked --lib referrals::tests::mysql_create -- --ignored --test-threads=1
```

Use a dedicated empty schema. `cloud_controller_response_parity` additionally
runs the original Cloud `ReferralController.php` and validator through the
isolated PHP adapter `tests/support/referral_cloud_oracle.php`, against the
separate `referral_services_cloud_test` schema. Set `REFERRAL_CLOUD_ORACLE_URL`
and `ASSETS_SERVER_FOLDER=https://assets.test/` and run the tests serially.
Only generated `created_at`/`updated_at` values are normalized during comparison.
The adapter is test infrastructure and must never be exposed as an API service.

### Revocation on device logout

`POST /api/auth/revoke` accepts `{"refresh_token":"..."}` without an access header.
It deletes the matching server session, invalidating all access/refresh tokens
for that session. A current or previously consumed refresh token can revoke its
own session (covers logout racing with rotation). A forged secret cannot revoke
someone else's session. Unknown/already-revoked valid-format tokens return HTTP
200 with `{"revoked":true}`. Malformed requests return 400; Redis outages return
503 so an offline logout queue can retry safely. `/api/auth/logout` and
`/api/auth/logout-all` remain available with Bearer authentication.
