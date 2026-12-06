> Jenkins deployment connects the Rust driver API and dispatcher through
> `my_reaxium_api_network`, with Angular receiving events through the existing
> reverse proxy URL. PHP is not required, and ZeroMQ is disabled in that deployment.
> See [Jenkins deployment](ci_cd/README.md#shared-application-network).

# driver-ws-dispacher

Standalone Rust HTTP dispatcher and WAMP v1 WebSocket server, replacing
ReaxiumCloud's `WebSocketPusher/dispatch` and Ratchet broadcaster together.
The new HTTP path needs no PHP process. An optional legacy ZeroMQ input also accepts
messages from existing PHP publishers without changing their message format.

## Jenkins dev/prod deployment

Use two jobs: [JenkinsfileBuild](ci_cd/JenkinsfileBuild) for BUILD_SIZE and
[JenkinsfileDeploy](ci_cd/JenkinsfileDeploy) for DEV/PROD deployment. In the current
repository, their Jenkins script paths start with `driver-ws-dispacher/ci_cd/`.
See [Jenkins setup and migration](ci_cd/README.md) for job fields, Vault keys,
version promotion, and replacing the old PHP WebSocket process.

## Run

Requires Rust 1.90 or newer and access to the existing MySQL database.
The database account needs SELECT on `device_traffic`, `routes`, `route_users`,
`users`, `business_routes`, and `business`. This service creates no production tables.

```sh
cp .env.example .env
# Configure database access and dispatcher credentials in .env.
cargo run
```

For native `cargo run`, use the database address reachable from the host in
`DATABASE_URL`. The example uses `127.0.0.1:3306`, shared with the host in local Docker mode.

## Build and run scripts

From the project directory:

```sh
./build-run/build.sh
./build-run/run.sh
```

Both scripts also work when invoked by absolute path from another directory.
`build.sh` builds the Docker image; if `.env` is missing, it creates a private copy
of `.env.example`. Configure that file before starting. Rust is not required on
the host. `run.sh` starts the image in the background without rebuilding, using
Linux host networking to reach the same local MySQL connection as the API.

Build options can be passed as `./build-run/build.sh --no-cache`; recreate an existing
container with `./build-run/run.sh --force-recreate`. Existing `.env` values are preserved.
Neither script publishes ports or restarts the device API. A successful start
command does not guarantee database readiness; inspect `docker compose logs -f`.
Follow the last 100 log lines with `./build-run/logs.sh` (Ctrl+C stops following
without stopping the service). Add options such as
`./build-run/logs.sh --timestamps --tail=500`.
Stop the dispatcher with `./build-run/stop.sh`. This preserves its container and
configuration. Use `./build-run/run.sh` to start it again.

## Private local Docker deployment

The local Compose setup uses `network_mode: host` on Linux. MySQL at
`127.0.0.1:3306` is the same server reached by a host-networked driver API.
Compose explicitly binds HTTP to `127.0.0.1:8082` and WebSocket to
`127.0.0.1:8585`; these listeners are not reachable from external machines.
Port 8082 avoids the driver API's default port 8080. Override the ports with
`DISPATCHER_HTTP_PORT` and `DISPATCHER_WS_PORT` in `.env`.

Configure the native or host-networked calling API with:

```dotenv
DEVICES_API_EXPORT_DEVICE_STATUS_URL=http://127.0.0.1:8082/WebSocketPusher/dispatch
DISPATCHER_USERNAME=device-api
DISPATCHER_PASSWORD=the-same-secret-configured-on-the-dispatcher
```

Keep Basic authentication enabled. `DATABASE_URL` uses the same host, port,
database and credentials as `driver_app_api/.env`. No MySQL grants are changed.
Docker service-name URLs from the earlier bridge setup do not apply in host mode.
Bridge-networked callers cannot reach these loopback listeners; local callers and
a reverse proxy must use host networking or run directly on the host. The Jenkins deployment uses the shared private Docker network; see
[deployment configuration](ci_cd/README.md#shared-application-network).

```sh
curl --fail http://127.0.0.1:8082/ready
```

`GET /health` checks the HTTP process. `GET /ready` checks database connectivity.

## Dispatch contract

POST `/WebSocketPusher/dispatch` or
`/school_bus_cloud/WebSocketPusher/dispatch` with HTTP Basic credentials configured
through `DISPATCHER_USERNAME` and `DISPATCHER_PASSWORD`. These are service-specific
credentials; this project does not authenticate against Cloud user accounts.

```sh
curl --user "$DISPATCHER_USERNAME:$DISPATCHER_PASSWORD" \
  -H 'Content-Type: application/json' \
  http://localhost:8082/WebSocketPusher/dispatch \
  --data '{"ReaxiumParameters":{"WebSocketPusher":{"content":{"device_id":935,"traffic_label":"ACCESS_TRAFFIC"}}}}'
```

`content` must be an object with a positive integer `device_id` (a numeric string
is also accepted). All other payload fields are passed through. The service:

1. Reads the device's latest `device_traffic`, ordered by `traffic_date`.
2. Uses that record's route, regardless of route fields supplied in the payload.
3. Unions businesses associated with route users, explicit `business_routes`,
   and every business with `business_type_id = 3`.
4. Removes duplicates, creates `CHANNEL_REAXIUM_SCHOOL_BUSINESS_<id>` channels,
   and overwrites `content.channels` with the full recipient list.
5. Publishes one event per channel to connected subscribers.

Success is HTTP 200 with `ReaxiumResponse.code = 0` and message
`SUCCESSFUL REQUEST`. Invalid requests return 400, invalid credentials 401,
missing device traffic 422, and recipient lookup failures 503, with nonzero codes.
Unlike the PHP implementation, lookup failures do not silently report success.
No subscribers is a successful dispatch. Acceptance does not acknowledge delivery
at a browser. No device status or traffic records are written.

## WebSocket compatibility

WebSocket upgrades are served at `/`, `/sb_wss`, and `/sb_wss/` on port 8585.
The server accepts the `wamp` subprotocol and clients without a subprotocol.
It implements the WAMP v1 subset used by the existing Autobahn dashboard:

```text
server welcome:     [0, "session-id", 1, "driver-ws-dispacher/0.1"]
client subscribe:   [5, "CHANNEL_REAXIUM_SCHOOL_BUSINESS_42"]
client unsubscribe: [6, "CHANNEL_REAXIUM_SCHOOL_BUSINESS_42"]
server event:       [8, "CHANNEL_REAXIUM_SCHOOL_BUSINESS_42", {"channel":"CHANNEL_REAXIUM_SCHOOL_BUSINESS_42","content":{...}}]
```

WAMP prefix declarations are supported. RPC, client publishing, malformed frames,
and invalid channels close the connection. Subscriptions are per connection, so
one dashboard unsubscribing does not remove other dashboards' subscriptions.

As in the existing Ratchet server, WebSocket subscriptions are unauthenticated:
any connected client can subscribe to a valid business channel. Deploy behind
the appropriate existing access controls. TLS terminates at the reverse proxy;
use a host-networked or host-native proxy and forward upgrade headers to
`http://127.0.0.1:8585/sb_wss/`. Publish only the proxy's intended public
HTTPS entry point. A private container network does not authenticate dashboard
users accessing a public proxy: enforce user and business authorization at that
boundary before exposing these subscriptions.

## Legacy ZeroMQ input

Existing PHP `WebSocketPusher::push` publishers can send their original single-frame
JSON envelope to the Rust PULL socket:

```json
{"channel":"CHANNEL_REAXIUM_SCHOOL_BUSINESS_1","content":{"device_id":699}}
```

`ZMQ_BIND` defaults to `tcp://127.0.0.1:5555`. Native execution can disable the
listener with an empty `ZMQ_BIND`. Local Compose always enables loopback input;
`DISPATCHER_ZMQ_PORT` changes its port. Only loopback TCP addresses are accepted,
because the legacy input has no authentication. Do not proxy it publicly.

These messages already contain their recipient channel. Rust preserves the
channel and content, without repeating database routing or adding `channels`.
They enter the same in-memory broadcast channel as HTTP events and arrive at
browsers in the same WAMP event envelope. Malformed JSON, multipart messages,
invalid business channels, missing content and frames over 1 MiB are rejected;
a malformed message does not stop the listener. Frame size is checked after
receipt, so this is a trusted local compatibility input, not an untrusted network
boundary. Events remain live-only with no persistence or replay.

For replacement on the original ports:

1. Test Rust on spare WebSocket/ZeroMQ ports while PHP is running.
2. Stop only the old PHP WebSocket process; preserve the Cloud HTTP application.
3. Start Rust on WebSocket port 8585 and ZeroMQ port 5555 in the **same network
   namespace as the PHP publishers**. If Cloud runs in Docker, their
   `127.0.0.1:5555` is inside that container; running Rust on the host alone will
   not receive those messages. Use the Cloud container's network namespace (for
   example Docker `--network container:<cloud-container>`) or configure a
   reachable publisher endpoint. Do not change the local Compose file blindly
   for production.
4. Preserve the public WebSocket URL, path, WAMP protocol and existing proxy/port
   mappings. Local Compose binds WebSocket to loopback; production must make it
   reachable by the existing proxy in its actual network topology. A shared
   namespace deployment can retain Cloud's existing published ports.
5. Verify legacy traffic reaches existing dashboards. Keep the old Cloud HTTP
   dispatch endpoint: it can continue routing events and pushing ZeroMQ messages
   to Rust. Migrate HTTP callers separately if desired.

An occupied port fails startup. Existing WebSocket connections disconnect during
replacement and reconnect using the dashboard's current retry behavior. There is
no guarantee of delivery during that gap. This change does not stop or replace any
running PHP service automatically.

RabbitMQ is an alternative event transport, but PHP's ZeroMQ publishers cannot
speak AMQP. A RabbitMQ migration needs publisher changes or a bridge and a separate
broadcast exchange/queue topology. Do not consume the device API's telemetry work
queue for broadcasting: that would compete with its database-processing worker.

## Migration and operating limits

Change the device services' export URL to this HTTP endpoint and configure matching
Basic credentials. In `driver_app_api`, these settings are
`DEVICES_API_EXPORT_DEVICE_STATUS_URL`, `DISPATCHER_USERNAME`, and
`DISPATCHER_PASSWORD`. Route dashboard WebSocket connections to the new server.
Existing applications are not modified by this project.

Run one instance per tenant/database. HTTP ingestion and WebSocket connections
must reach the same process. Multiple replicas require a shared pub/sub bus first;
a load balancer alone will lose cross-instance events. Events are live-only,
without persistence or replay. Each connection has a 1024-event backlog; lagging
clients disconnect and must reconnect and reload current state. Writes time out
after five seconds. HTTP bodies are limited to 1 MiB, WebSocket frames to 64 KiB,
and each connection to 64 subscriptions and 64 prefixes.

## Manual browser test

Open `tests/websocket-test.html` in a browser on the same machine as the
dispatcher. Choose a business ID associated with a test device's latest route,
click **Connect**, then POST an event to the HTTP dispatcher using that device ID.
The page displays the WAMP welcome and any received events, retaining the last
100 log entries. It contains no service credentials and does not publish events.

## Validation

```sh
cargo test
cargo clippy --all-targets -- -D warnings
# Use an empty disposable MySQL database. Fixtures create and drop test tables.
TEST_DATABASE_URL=mysql://user:password@localhost/test cargo test -- --ignored
```

Tests include an actual ZeroMQ PUSH → Rust PULL → WebSocket/WAMP round trip,
invalid-message recovery, port conflicts and listener shutdown. Tests also cover HTTP authentication and validation, actual WebSocket WAMP framing,
channel filtering, per-client unsubscribe isolation, and database-backed recipient
selection and dispatch. The database test verifies latest-route selection,
deduplication, global type-3 recipients, payload preservation and missing traffic.
