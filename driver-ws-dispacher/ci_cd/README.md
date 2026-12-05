# Jenkins build and deployment

Create a Jenkins **Pipeline from SCM** job using the `driver_app_api` repository
and this script path:

```text
driver-ws-dispacher/ci_cd/Jenkinsfile
```

The dispatcher is an independent Cargo workspace inside that repository. The
parent API Docker context excludes it. After moving it to its own repository,
change the job's repository and script path to `ci_cd/Jenkinsfile`; the pipeline
automatically detects both layouts. It checks out the branch configured on the
Jenkins job and archives only the dispatcher's committed files for deployment.
Commit and push the new files before running the job.

## Jenkins prerequisites

Use a trusted Linux agent with Docker/BuildKit, Python 3, Bash and Git. Install the
HashiCorp Vault, SSH Pipeline Steps and Credentials Binding plugins. Configure:

| Location | Required settings |
| --- | --- |
| Jenkins credential `vault-token` | Existing Vault authentication used by the other jobs |
| Jenkins Secret file `reaxium-known-hosts` | Verified SSH host keys for deployment hosts |
| Vault `kv/jenkins/HUB_DOCKER` | `username`, `password` for pushing/pulling `reaxiumapps/driver-ws-dispacher` |
| Vault `kv/jenkins/DEV_SSH_PRIVATE_KEY` | `username`, `private_key` |
| Vault `kv/jenkins/PROD_SSH_PRIVATE_KEY` | `username`, `private_key` |
| Vault `kv/jenkins/MACHINE` | `<CLIENT>_DEV_IP` and `<CLIENT>_PROD_IP` |
| Vault `kv/reaxium_ci/device_api/<CLIENT>_<ENVIRONMENT>` | `SCHOOL_BUS_DATASOURCE_URL`, `SCHOOL_BUS_DATASOURCE_USERNAME`, `SCHOOL_BUS_DATASOURCE_PASSWORD`, `DISPATCHER_USERNAME`, `DISPATCHER_PASSWORD` |

These reuse the existing device API database and outbound dispatcher credentials.
The pipeline uses the same Jenkins-local Vault address, `http://vault:8200`, and
KV v2 as the current driver API jobs. It does not require a new GitHub token;
Jenkins uses the SCM credentials configured on the job.

Compose 2.30+ is also needed on agents that run the optional Compose template
checks. Agents without Compose skip those template checks.

The deployment host needs Docker Compose **2.30+** (raw env_file support), Bash,
`flock`, access to the image registry, and a Docker-capable SSH account able to
create `/home/ubuntu/installation/git_base_files/driver-ws-dispacher`. No Rust
installation is needed on the target. Images target `linux/amd64`.

The SSH host-key file must contain independently verified keys; the pipeline does
not disable host-key checking. It loads only the five necessary application
settings from Vault, writes a private runtime env file, and transfers it over SSH.
The target keeps its active/previous runtime configuration under `.deployment/`
with directory mode 700 and file mode 600. Registry credentials and failed
candidate files are cleaned up after deployment. No secrets enter the image,
Git archive, version tag, command arguments or committed `.env` files. Docker
administrators can inspect container environment settings.

## Build and promote

For a development build:

| Parameter | Value |
| --- | --- |
| `CLIENT` | Existing client identifier, e.g. `MARTIN_COUNTY` |
| `ENVIRONMENT` | `DEV` |
| `BUILD_IMAGE` | `true` |
| `DEPLOY` | `true` (or `false` for CI only) |
| `IMAGE_TAG` | Leave blank to use `<commit>-<Jenkins build number>` |
| `LEGACY_LOCATION` | See below |

CI runs the Python deployment/configuration tests, shell syntax checks, Rust unit
and WebSocket/ZeroMQ integration tests, then creates and pushes the release image.
The Rust database integration test remains opt-in and is skipped in this build;
CI does not connect to application databases. Release builds use cached dependency
and compilation mounts. Registry access is still needed on a cold agent.

Promote the **same tested tag** to production using `ENVIRONMENT=PROD`,
`BUILD_IMAGE=false`, `DEPLOY=true`, and the DEV job's exact `IMAGE_TAG`. Explicit
tags also support rollback. Avoid reusing tags for different source commits.
`FORCE_DEPLOYMENT=true` recreates an unchanged Rust image when needed.

## Stop the old PHP process, keep Cloud running

The old PHP WebSocket server and the remaining PHP application are different
processes. You will stop the old WebSocket server; the remaining PHP HTTP
controllers still publish to `127.0.0.1:5555`. That address must lead to Rust.

For the usual Cloud container deployment, select:

```text
LEGACY_LOCATION = CLOUD_CONTAINER
CLOUD_SERVICE = <existing Cloud Swarm service name>
```

For a non-Swarm container, leave `CLOUD_SERVICE` empty and set `CLOUD_CONTAINER`
to its Docker name. Specify exactly one. The deployment script resolves one
running local Cloud container and starts Rust using that container's network
namespace. It does not share its filesystem or stop any Cloud process.

This preserves:

- PHP publishing to `127.0.0.1:5555`.
- Cloud's existing WebSocket port mappings/proxy destination on port 8585.
- WAMP protocol, business channels and event envelopes used by the dashboards.
- The existing Cloud `/WebSocketPusher/dispatch` HTTP endpoint: it can keep routing
  messages and pushing them through ZeroMQ to Rust. HTTP callers need not migrate
  as part of the WebSocket replacement.

Rust's HTTP listener uses Cloud's network address on port 8082 for optional direct
internal calls. Its WebSocket listener uses Cloud's address on port 8585. ZeroMQ
stays on loopback port 5555. The deployment adds **no published ports** and uses
only Cloud's existing mappings; a mapping already published by Cloud remains
published. The Rust container has no separate service-name network address in
this mode.

Before the initial cutover, test on spare ports in a separate environment. Then
stop **only** Cloud's old Supervisor program `websocket`, for example:

```sh
docker exec <cloud-container> supervisorctl stop websocket
```

Run the dispatcher deployment after those listener ports are free. The pipeline
never executes this stop command itself. Existing dashboard connections reconnect;
events during the gap have no replay guarantee. If a first Rust deployment fails,
the candidate is stopped and the old PHP program remains under your control;
restart it manually if required.

A Rust deployment sharing a Cloud container's network is tied to that container.
After Cloud is recreated, stop/disable its old WebSocket program and deploy the
Rust dispatcher again so it joins the new container. For a permanent replacement,
disable the PHP program's auto-start in the Cloud deployment configuration and
arrange for this job to run after Cloud redeployments. This repository does not
modify Cloud's Supervisor or deployment configuration automatically.

Use `LEGACY_LOCATION=HOST` only if the remaining PHP publishers also run on the
host or use host networking. In that mode Rust binds HTTP `127.0.0.1:8082`,
WebSocket `127.0.0.1:8585`, and ZeroMQ `127.0.0.1:5555`. An existing host-side
reverse proxy must reach the loopback WebSocket listener. A normal bridge-networked
PHP container cannot reach the host's loopback by using its own `127.0.0.1`.

## Rollout and rollback

Deployments are serialized per client/environment. The script validates its
inputs and network target, pulls the candidate image before replacing Rust, and
waits up to 120 seconds for the database-backed `/ready` health check. Startup
also requires the WebSocket and ZeroMQ listeners to bind successfully.

If a Rust update fails, the script attempts to restore the previous Rust image
and its saved runtime settings. A failed first deployment stops only the new
Rust container. It never changes database grants, dashboard code, Cloud port
mappings, or unrelated services. Keep one dispatcher process per Cloud instance;
the in-memory broadcast bus does not support load-balanced replicas.

On the target, deployment files live under:

```text
/home/ubuntu/installation/git_base_files/driver-ws-dispacher/<CLIENT>_<ENVIRONMENT>
```

Native Rust `DATABASE_URL` and `DB_*` settings are also supported by
`runtime_config.py`, but the supplied Jenkins job explicitly reads the shared Java
`SCHOOL_BUS_DATASOURCE_*` Vault keys. JDBC-only query options are not copied to
SQLx; configure an explicit SQLx `DATABASE_URL` mapping in the job if custom TLS
parameters are required.

## Local validation

```sh
python3 -m unittest discover -s ci_cd -p 'test_*.py' -v
bash -n ci_cd/build.sh ci_cd/deploy.sh
# Optional, when a Groovy CLI is available:
groovy ci_cd/test_jenkins.groovy ci_cd/Jenkinsfile
```

Deployment tests mock Docker and cover shared-network-namespace selection, host
mode, pull failures, first-deploy failure handling, and image/config rollback.
They do not deploy or stop actual services.

The offline Groovy harness mocks Jenkins plugins and checks nested-repository DEV
build/deploy, standalone PROD promotion, input validation and secret cleanup. It
does not replace a first validation run on the actual Jenkins controller.
