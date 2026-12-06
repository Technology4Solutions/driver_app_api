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

Deployment uses `docker stack deploy`, matching the driver API. Docker Compose
is not required on the Jenkins agent or deployment host. The host must already
be a Swarm manager, with Bash, `flock`, image registry access, and an SSH account
able to deploy Docker services and create
`/home/ubuntu/installation/git_base_files/driver-ws-dispacher`. No Rust installation
is needed on the target. Images target `linux/amd64`.

The optional template test uses `docker stack config` when the Docker CLI is
available. It is skipped inside the Python-only CI check image. The deployment uses `stack deploy` directly; it does not require `stack config`
on the server. Docker validates the template while deploying.

SSH matches the driver API job: the username and private key come from
`kv/jenkins/<ENVIRONMENT>_SSH_PRIVATE_KEY`, and the host comes from
`kv/jenkins/MACHINE`. SSH Steps uses `identityFile` and `allowAnyHosts: true`,
so no separate known-hosts credential is required. The pipeline loads the five
application settings from Vault, writes a private runtime env file, and transfers
it over SSH.
The target keeps its active/previous runtime configuration under `.deployment/`
with directory mode 700 and file mode 600. Registry credentials and failed
candidate files are cleaned up after deployment. No secrets enter the image,
Git archive, version tag, command arguments or committed `.env` files. Docker
administrators can inspect service environment settings. Saved stack templates and private runtime files remain under `.deployment/`.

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
**Do not allow concurrent builds** in the job UI. Its parameters match the driver API:

| Parameter | Purpose |
| --- | --- |
| `BRANCH` | String Parameter; default `develop` |
| `CLIENT` | Choice Parameter; enter your supported client names in the UI |
| `ENVIRONMENT` | Choice Parameter: `DEV`, `PROD` |
| `DEPLOYMENT_TYPE` | Choice Parameter: `FULL_STACK`, `APPLICATION_ONLY`, `CLEAN_DEPLOYMENT` |
| `IMAGE_VERSION` | String Parameter, default `LATEST`; `LATEST` reads dispatcher VERSION from the selected branch; an explicit tag supports promotion/rollback |
| `FORCE_DEPLOYMENT` | Boolean Parameter, default false; recreate an unchanged dispatcher image |

FULL_STACK applies the dispatcher configuration and image, including first-time
installation. APPLICATION_ONLY requires an existing dispatcher. CLEAN_DEPLOYMENT
removes only the old dispatcher Swarm service after the new image is pulled,
then recreates it; it never removes Cloud, networks, databases or their volumes.
There are no separate broker/database components in the dispatcher stack.

Build once, deploy to DEV, then promote the same tested numeric version to PROD
using an explicit IMAGE_VERSION such as `0.1.1`. Avoid using LATEST when you need
to guarantee that production receives the exact version tested in DEV. Older
explicit tags also support rollback.

## Shared application network

Production uses the existing external, attachable Docker network
`my_reaxium_api_network`, also used by the Rust driver API. No Cloud container
name or PHP process is required. ZeroMQ is disabled in this deployment.
Like the driver API, deployment creates an attachable overlay network if it is
missing. The dispatcher runs as one Swarm replica attached to that network,
pinned to the deployment manager so it stays on the selected host. Updates stop
the old task before starting the new one; active WebSocket clients reconnect.
The stack name and network alias include the client and environment.

For CLIENT=MARTIN_COUNTY and ENVIRONMENT=DEV, configure the Rust API with:

```text
BROADCAST_ENABLED=true
DEVICES_API_EXPORT_DEVICE_STATUS_URL=http://driver-ws-dispacher-martin_county-dev:8082/WebSocketPusher/dispatch
```

Set these values in the driver API configuration, with matching
DISPATCHER_USERNAME and DISPATCHER_PASSWORD.
Apache on the host can retain its existing `localhost:8585` destination.
A proxy attached to the overlay network can alternatively use
`driver-ws-dispacher-martin_county-dev:8585`. Both `/` and `/sb_wss/` support
WebSocket upgrades. Angular needs no changes. HTTP port 8082 remains private. WebSocket port 8585 is published in host mode,
so Apache can keep `ProxyPass /sb_wss/ ws://localhost:8585/` and the dashboard
keeps its existing public URL. Host-mode publishing listens on the host's
interfaces; the server firewall must restrict direct access to 8585 if clients
should connect only through Apache. PROD uses the `-prod`
alias. Use a network-reachable database hostname, not container loopback.

## Port check and legacy cutover

Jenkins runs `ci_cd/prepare-ws-port.sh --check <dispatcher-service>` before the
deploy step. The deploy script runs `--release` under its deployment lock, after
the candidate image has been pulled and before applying the Rust stack.

- A free host port 8585 needs no action.
- An existing matching Rust service keeps its port during a normal update.
- A local Swarm service using `reaxiumapps/school_bus_backend_image` and the
  expected 8585-to-8585 host mapping is identified as legacy Cloud. The script
  removes only that published mapping with
  `docker service update --publish-rm target=8585,protocol=tcp,mode=host`.
  The explicit host mode is required to match the legacy mapping.
  The update uses stop-first ordering and a 180-second command timeout. It may
  restart the Cloud task and briefly interrupt its HTTP service.
- Unrelated services, legacy services on other hosts, and unidentified host
  listeners cause deployment to fail without killing arbitrary processes.

Removing the mapping releases Docker's reservation; killing PHP alone would not.
This does not stop the internal legacy PHP process or remove the Cloud service.
If the first Rust deployment fails, the script attempts to remove the candidate
service and restore Cloud's original port mapping. After successful cutover,
remove 8585 from future Cloud deployment definitions so Cloud redeployments do
not try to reclaim it. The host needs `ss` (the `iproute2` package).

## Rollout and rollback

Deployments are serialized per client/environment. The script validates its
inputs and network target, pulls the candidate image before replacing Rust, and
waits up to 180 seconds for the database-backed `/ready` health check. Startup
also requires the WebSocket listener to bind successfully; ZeroMQ is disabled.

If a Rust update fails, the script attempts to restore the previous Rust image
and its saved runtime settings. Rollback uses the saved stack template and runtime settings with the previous
service image digest, so it does not depend on a mutable tag. A failed first deployment removes
only the new dispatcher service. It never changes database grants, dashboard code, or unrelated services. The initial legacy cutover changes only Cloud's published
WebSocket port mapping; its HTTP and other port mappings are retained. Keep one dispatcher process per client/environment;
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

Deployment tests mock Docker and cover Swarm manager validation, shared overlay
creation, literal credentials, pull failures, readiness failures, forced updates,
clean deployments, and restoration of the previous image/configuration. The
Docker CLI template test also checks literal secret preservation on rollback.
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
