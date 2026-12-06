// Offline control-flow checks. Jenkins plugins/SSH/Docker are mocked.
import org.codehaus.groovy.control.CompilerConfiguration

abstract class PipelineHarness extends Script {
    Map params = [:]
    Map env = [GIT_BRANCH: 'origin/develop', BUILD_NUMBER: '42', DOCKER_CONFIG: '', HOST_IP: 'host.example', SSH_USERNAME: 'ubuntu']
    Map currentBuild = [:]
    Map scm = [userRemoteConfigs: [[url: 'https://example.invalid/repository.git']]]
    List calls = []
    boolean nested = true
    boolean failPreparation = false
    boolean checkKnownHosts = true
    def node(Closure body) { body() }
    def timeout(Map settings, Closure body) { body() }
    def properties(List settings) { calls << [parameters: settings.find { it instanceof List } ?: []] }
    def disableConcurrentBuilds() { 'no-concurrent-builds' }
    def parameters(List settings) { settings }
    def string(Map settings) { settings + [parameterType: 'string'] }
    def choice(Map settings) { settings + [parameterType: 'choice'] }
    def booleanParam(Map settings) { settings }
    def checkout(Object source) { calls << [step: 'checkout', source: source]; [GIT_BRANCH: env.GIT_BRANCH] }
    def deleteDir() { calls << [deletedDirectory: true] }
    def readFile(String path) { '0.1.1\n' }
    def writeFile(Map settings) { calls << [write: settings.file] }
    def fileExists(String path) { path == 'driver-ws-dispacher/Cargo.toml' ? nested : true }
    def pwd(Map options) { '/tmp/dispatcher-jenkins-mock' }
    def stage(String name, Closure body) { calls << [stage: name]; body() }
    def dir(String path, Closure body) { calls << [directory: path]; body() }
    def withEnv(List settings, Closure body) {
        def previous = new LinkedHashMap(env)
        settings.each { entry -> def pair = entry.split('=', 2); env[pair[0]] = pair[1] }
        try { body() } finally { env.clear(); env.putAll(previous) }
    }
    def withVault(Map settings, Closure body) {
        calls << [vault: settings.vaultSecrets.collect { it.path.toString() }]
        def previous = new LinkedHashMap(env)
        settings.vaultSecrets.each { secret -> secret.secretValues.each { value -> env[value.envVar] = 'mock-value' } }
        env.HOST_IP = 'host.example'; env.SSH_USERNAME = 'ubuntu'
        try { body() } finally { env.clear(); env.putAll(previous) }
    }
    def file(Map settings) { settings }
    def withCredentials(List settings, Closure body) {
        env.KNOWN_HOSTS_FILE = '/tmp/mock-known-hosts'
        body()
    }
    def sh(Object command) {
        calls << [shell: command instanceof Map ? command.script : command, environment: new LinkedHashMap(env)]
        command instanceof Map && command.returnStdout ? '0123456789ab\n' : 0
    }
    def sshPut(Map settings) { calls << [upload: settings] }
    def sshCommand(Map settings) {
        calls << [remote: settings]
        if (checkKnownHosts) {
            assert settings.remote.allowAnyHosts == false
            assert settings.remote.knownHosts == '/tmp/mock-known-hosts'
        }
        if (failPreparation && settings.command.contains('tar -xf')) throw new IllegalStateException('mock preparation failure')
        ''
    }
    def error(String message) { throw new IllegalArgumentException(message) }
}

def base = [CLIENT: 'TEST', ENVIRONMENT: 'DEV', DEPLOYMENT_TYPE: 'FULL_STACK',
            IMAGE_VERSION: 'LATEST', LEGACY_LOCATION: 'CLOUD_CONTAINER', CLOUD_SERVICE: 'Cloud_app',
            CLOUD_CONTAINER: '', FORCE_DEPLOYMENT: false]
def directory = new File(args ? args[0] : 'ci_cd')
def configuration = new CompilerConfiguration(scriptBaseClass: PipelineHarness.name)
def runCase = { String file, Map settings, boolean nested, boolean failPreparation = false ->
    def script = new GroovyShell(PipelineHarness.classLoader, new Binding(), configuration).parse(new File(directory, file))
    script.setParams(settings)
    script.setNested(nested)
    script.setFailPreparation(failPreparation)
    script
}

def build = runCase('JenkinsfileBuild', [BUILD_SIZE: 'PATCH'], true)
build.run()
assert build.calls.any { it.directory == 'driver-ws-dispacher' }
assert build.calls.any { it.source?.branches?.first()?.name?.toString() == '*/develop' }
assert build.calls.any { it.shell == 'bash ci_cd/build.sh -t "$BUILD_INCREMENT" --platform linux/amd64' && it.environment.BUILD_INCREMENT == 'patch' }
assert build.calls.any { it.shell?.contains('git push origin') && it.environment.DISPATCHER_VERSION_FILE == 'driver-ws-dispacher/VERSION' && it.environment.RELEASE_BRANCH == 'develop' }
assert !build.calls.any { it.remote || it.upload }
assert !build.calls.any { it.vault?.any { path -> path.contains('SSH_PRIVATE_KEY') || path.contains('reaxium_ci/') } }

def standaloneBuild = runCase('JenkinsfileBuild', [BUILD_SIZE: 'MINOR', BRANCH: 'release/test'], false)
standaloneBuild.env.GIT_BRANCH = 'origin/unrelated-bootstrap-branch'
standaloneBuild.run()
assert standaloneBuild.calls.any { it.source?.branches?.first()?.name?.toString() == '*/release/test' }
assert standaloneBuild.calls.any { it.shell?.contains('git push origin') && it.environment.DISPATCHER_VERSION_FILE == 'VERSION' && it.environment.RELEASE_BRANCH == 'release/test' && it.environment.BUILD_INCREMENT == 'minor' }

def dev = runCase('JenkinsfileDeploy', base, true)
dev.run()
assert !dev.calls.any { it.parameters }
assert dev.calls.any { it.shell == 'bash ci_cd/render-runtime.sh "$RUNTIME_FILE"' }
assert dev.calls.any { it.directory == 'driver-ws-dispacher' }
assert dev.calls.any { it.vault?.contains('kv/reaxium_ci/driver_ws_dispatcher/TEST_DEV') }
assert dev.calls.any { it.remote?.command?.contains('--env DEV --version 0.1.1 --location CLOUD_CONTAINER --all --cloud-service Cloud_app') }
assert !dev.calls.any { it.shell?.contains('bash ci_cd/build.sh') || it.shell?.contains('git push') }
assert dev.calls.any { it.shell?.contains('git archive') && it.environment.DISPATCHER_PROJECT_DIR == 'driver-ws-dispacher' }

def prod = runCase('JenkinsfileDeploy', base + [ENVIRONMENT: 'PROD', BRANCH: 'feature/dispatcher-release', IMAGE_VERSION: '0.0.9', DEPLOYMENT_TYPE: 'APPLICATION_ONLY', LEGACY_LOCATION: 'HOST', CLOUD_SERVICE: ''], false)
prod.run()
assert prod.calls.any { it.directory == '.' }
assert prod.calls.any { it.source?.branches?.first()?.name?.toString() == '*/feature/dispatcher-release' }
assert prod.calls.any { it.vault?.contains('kv/reaxium_ci/driver_ws_dispatcher/TEST_PROD') }
assert prod.calls.any { it.remote?.command?.contains('--env PROD --version 0.0.9 --location HOST --app') }
assert !prod.calls.any { it.shell?.contains('bash ci_cd/build.sh') || it.shell?.contains('git push') }
assert prod.calls.any { it.shell?.contains('git archive') && it.environment.DISPATCHER_PROJECT_DIR == '.' }

def clean = runCase('JenkinsfileDeploy', base + [DEPLOYMENT_TYPE: 'CLEAN_DEPLOYMENT'], true)
clean.run()
assert clean.calls.any { it.remote?.command?.contains('--clean') }
assert !clean.calls.any { it.remote?.command?.contains('supervisorctl') }

def failed = runCase('JenkinsfileDeploy', base, true, true)
try { failed.run(); assert false: 'Expected preparation failure' } catch (IllegalStateException expected) { }
assert failed.calls.any { it.remote?.command?.startsWith('rm -f ') && it.remote.command.contains('registry/config.json') }
assert failed.calls.any { it.shell == 'rm -f "$KEY_FILE" "$RUNTIME_FILE" "$DEPLOY_ARCHIVE"' }

def invalid = runCase('JenkinsfileDeploy', base + [CLIENT: 'unsafe;command'], true)
try { invalid.run(); assert false: 'Expected invalid client rejection' } catch (IllegalArgumentException expected) { }
assert !invalid.calls.any { it.vault || it.remote || it.upload }
for (file in ['JenkinsfileBuild', 'JenkinsfileDeploy']) {
    def invalidBranch = runCase(file, base + [BUILD_SIZE: 'PATCH', BRANCH: 'unsafe;command'], true)
    try { invalidBranch.run(); assert false: 'Expected invalid branch rejection' } catch (IllegalArgumentException expected) { }
    assert !invalidBranch.calls.any { it.vault || it.remote || it.source }
}

def parent = new File(directory, '../..')
if (new File(parent, 'services/device-api/Cargo.toml').exists()) {
    def apiBuild = runCase('../../ci_cd/JenkinsfileBuild', [BUILD_SIZE: 'PATCH', BRANCH: 'feature/api-release'], true)
    apiBuild.run()
    assert apiBuild.calls.any { it.shell?.contains('git clone --branch "$SOURCE_BRANCH"') && it.environment.SOURCE_BRANCH == 'feature/api-release' }
    assert apiBuild.calls.any { it.shell?.contains('git push origin "HEAD:$SOURCE_BRANCH"') && it.environment.SOURCE_BRANCH == 'feature/api-release' }
    assert !apiBuild.calls.any { it.remote || it.upload }

    def apiDeploy = runCase('../../ci_cd/JenkinsfileDeploy', [CLIENT: 'TEST', ENVIRONMENT: 'PROD', DEPLOYMENT_TYPE: 'FULL_STACK', IMAGE_VERSION: 'LATEST', FORCE_DEPLOYMENT: false, BRANCH: 'release/api-v2'], true)
    apiDeploy.setCheckKnownHosts(false)
    apiDeploy.run()
    assert !apiDeploy.calls.any { it.parameters }
    assert apiDeploy.calls.any { it.source?.branches?.first()?.name?.toString() == '*/release/api-v2' }
    assert apiDeploy.calls.any { it.shell == 'git archive --format=tar -o deployment.tar HEAD' }
    assert !apiDeploy.calls.any { it.shell?.contains('git push') || it.shell?.contains('bash ci_cd/build.sh') }

    for (file in ['JenkinsfileBuild', 'JenkinsfileDeploy']) {
        def invalidApiBranch = runCase('../../ci_cd/' + file, base + [BUILD_SIZE: 'PATCH', BRANCH: 'bad;command'], true)
        try { invalidApiBranch.run(); assert false: 'Expected invalid API branch rejection' } catch (IllegalArgumentException expected) { }
        assert !invalidApiBranch.calls.any { it.vault || it.remote || it.source }
    }
}
println 'Jenkins flow checks passed: source branch selection in all four jobs, matching version-push branches, independent build/deploy, promotion and secret cleanup.'
