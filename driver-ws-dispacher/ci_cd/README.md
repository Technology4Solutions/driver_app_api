# Jenkins build and deployment

Create two Jenkins **Pipeline from SCM** jobs, matching the driver API layout:

| Job name | Script path in the driver_app_api repository |
| --- | --- |
| `build_driver_ws_dispacher` | `driver-ws-dispacher/ci_cd/JenkinsfileBuild` |
| `deploy_driver_ws_dispacher` | `driver-ws-dispacher/ci_cd/JenkinsfileDeploy` |

Build jobs declare their parameters in the Jenkinsfile. Deployment parameters
for both projects are managed in the Jenkins job UI so custom CLIENT dropdown
choices are preserved. Create **BRANCH** as a String Parameter with default `develop`. Enter a plain branch name such as
`YA-DRIVER-WS-DISPACHER` or `feature/example`, without the `*/` SCM prefix.
Build jobs publish their VERSION commit back to that selected branch; deploy jobs
check out that branch before archiving files and resolving IMAGE_VERSION=LATEST.

There are two separate branch choices:

1. **Job configuration → Pipeline → SCM → Branch Specifier** chooses where Jenkins
   loads the Jenkinsfile. This happens before the pipeline and its parameters run.
   That branch must already contain the Script Path file.
2. **Build with Parameters → BRANCH** selects the application/configuration source
   after Jenkins has loaded the pipeline. It does not repair a missing Jenkinsfile
   in the SCM branch selected by the job configuration.

Until these files are merged into develop, configure the jobs to load their
Jenkinsfiles from `*/YA-DRIVER-WS-DISPACHER` and push the updated files there.
For dispatcher builds/deployments, also set BRANCH to `YA-DRIVER-WS-DISPACHER`
because develop does not yet contain the dispatcher project. After merging,
`*/develop` and the default BRANCH=develop can be used normally.

Use an HTTPS Git repository URL for build jobs so version pushes can authenticate
with the existing GitHub token. The dispatcher build updates only its own
`VERSION`, never the driver API's root `VERSION`.

The dispatcher is an independent Cargo workspace inside that repository. After
moving it to its own repository, use script paths `ci_cd/JenkinsfileBuild` and
`ci_cd/JenkinsfileDeploy`; both detect the standalone layout automatically. Commit
and push the new files before creating the jobs. The combined Jenkinsfile has
been removed.

## Jenkins prerequisites

Use a trusted Linux agent with Docker/BuildKit, Bash and Git. Python is provided by the CI helper image;
it does not need to be installed on the Jenkins agent. Install the
HashiCorp Vault, SSH Pipeline Steps and Credentials Binding plugins. Configure:

| Location | Required settings |
| --- | --- |
| Jenkins credential `vault-token` | Existing Vault authentication used by the other jobs |
| Jenkins Secret file `reaxium-known-hosts` | Verified SSH host keys for deployment hosts |
| Vault `kv/jenkins/GITHUB_TOKEN` | `token` with permission to push the build job's dispatcher VERSION commit |
| Vault `kv/jenkins/HUB_DOCKER` | `username`, `password` for pushing/pulling `reaxiumapps/driver-ws-dispacher` |
| Vault `kv/jenkins/DEV_SSH_PRIVATE_KEY` | `username`, `private_key` |
| Vault `kv/jenkins/PROD_SSH_PRIVATE_KEY` | `username`, `private_key` |
| Vault `kv/jenkins/MACHINE` | `<CLIENT>_DEV_IP` and `<CLIENT>_PROD_IP` |
| Vault `kv/reaxium_ci/driver_ws_dispatcher/<CLIENT>_<ENVIRONMENT>` | `SCHOOL_BUS_DATASOURCE_URL`, `SCHOOL_BUS_DATASOURCE_USERNAME`, `SCHOOL_BUS_DATASOURCE_PASSWORD`, `DISPATCHER_USERNAME`, `DISPATCHER_PASSWORD` |

This dedicated dispatcher secret should use the same database settings as the
driver API and matching outbound dispatcher credentials.
The pipeline uses the same Jenkins-local Vault address, `http://vault:8200`, and
KV v2 as the current driver API jobs. Checkout uses the Jenkins job's SCM credentials; the build job uses the existing
`kv/jenkins/GITHUB_TOKEN` to push its VERSION commit, like the driver API.

The Python check image does not include Docker Compose, so its optional Compose
template test is skipped there. The target host validates the template before
changing a running service. Local validation with Compose 2.30+ also exercises
that template test.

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

## Build job

`build_driver_ws_dispacher` has **BRANCH** (default `develop`) and **BUILD_SIZE**, with `PATCH`,
`MINOR`, or `MAJOR`. The dispatcher starts at `VERSION=0.1.0`; a PATCH build
publishes `reaxiumapps/driver-ws-dispacher:0.1.1`, writes `0.1.1` to the dispatcher
VERSION file, commits it, and pushes it back to the configured source branch.
Minor and major increments reset the lower version components.

CI runs Python deployment/configuration tests inside a Python Docker stage,
shell syntax checks on the agent, optional
Groovy control-flow tests, and Rust tests before producing the release image.
VERSION is written only after the Docker build and push succeed. The Rust database
integration test remains opt-in and is skipped; CI does not connect to application
databases. Dependency and compilation caches are preserved between builds.
This job never deploys or reads environment-specific database/SSH credentials.

## Deploy job

`deploy_driver_ws_dispacher` deploys an already built image and never builds or
bumps VERSION. Enable **This project is parameterized** in the Jenkins job UI and
create the parameters below. The deploy Jenkinsfiles intentionally do not call
`properties`, so they do not overwrite UI-defined parameters. Also enable
**Do not allow concurrent builds** in the job UI. Its parameters match the driver API, plus the listener-location
settings needed for legacy PHP compatibility:

| Parameter | Purpose |
| --- | --- |
| `BRANCH` | String Parameter; default `develop` |
| `CLIENT` | Choice Parameter; enter your supported client names in the UI |
| `ENVIRONMENT` | Choice Parameter: `DEV`, `PROD` |
| `DEPLOYMENT_TYPE` | Choice Parameter: `FULL_STACK`, `APPLICATION_ONLY`, `CLEAN_DEPLOYMENT` |
| `IMAGE_VERSION` | String Parameter, default `LATEST`; `LATEST` reads dispatcher VERSION from the selected branch; an explicit tag supports promotion/rollback |
| `FORCE_DEPLOYMENT` | Boolean Parameter, default false; recreate an unchanged dispatcher image |
| `LEGACY_LOCATION` | Choice Parameter: `CLOUD_CONTAINER`, `HOST` |
| `CLOUD_SERVICE` | String Parameter, default empty; existing Cloud Swarm service name; use this or CLOUD_CONTAINER |
| `CLOUD_CONTAINER` | String Parameter, default empty; alternatively, the existing Cloud Docker container name |

FULL_STACK applies the dispatcher configuration and image, including first-time
installation. APPLICATION_ONLY requires an existing dispatcher. CLEAN_DEPLOYMENT
removes only the old Rust dispatcher container after the new image is pulled,
then recreates it; it never removes Cloud, networks, databases or their volumes.
There are no separate broker/database components in the dispatcher stack.

Build once, deploy to DEV, then promote the same tested numeric version to PROD
using an explicit IMAGE_VERSION such as `0.1.1`. Avoid using LATEST when you need
to guarantee that production receives the exact version tested in DEV. Older
explicit tags also support rollback.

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
`runtime_config.py`, but the supplied Jenkins job explicitly reads the dispatcher
`SCHOOL_BUS_DATASOURCE_*` Vault keys. JDBC-only query options are not copied to
SQLx; configure an explicit SQLx `DATABASE_URL` mapping in the job if custom TLS
parameters are required.

## Local validation

```sh
# Run Python checks without installing Python on the host:
docker build --target ci-checks -f ci_cd/Dockerfile .
# Or, when Python is available locally:
python3 -m unittest discover -s ci_cd -p 'test_*.py' -v
bash -n ci_cd/build.sh ci_cd/deploy.sh
# Optional, when a Groovy CLI is available:
groovy ci_cd/test_jenkins.groovy ci_cd
```

Deployment tests mock Docker and cover shared-network-namespace selection, host
mode, pull failures, first-deploy failure handling, and image/config rollback.
They do not deploy or stop actual services.

The offline Groovy harness mocks Jenkins plugins and checks all four jobs
when the parent API repository is present, including branch selection and
version-push targets, separate builds/deployments, DEV/PROD promotion,
input validation and secret cleanup. It
does not replace a first validation run on the actual Jenkins controller.

The build version increment uses Bash, matching the driver API. Python checks
run in the `ci-checks` Docker stage, and deploy configuration generation runs in
`python:3.12-slim-bookworm` with networking disabled and no workspace bind mounts.
This supports Jenkins agents running inside containers with the host Docker
socket. Vault values are passed by environment-variable name, not in arguments;
the generated runtime file is redirected to a private file rather than logs.
