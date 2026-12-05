// Offline control-flow checks. Jenkins plugins/SSH/Docker are mocked.
import org.codehaus.groovy.control.CompilerConfiguration

abstract class PipelineHarness extends Script {
    Map params = [:]
    Map env = [BUILD_NUMBER: '42', DOCKER_CONFIG: '', HOST_IP: 'host.example', SSH_USERNAME: 'ubuntu']
    Map currentBuild = [:]
    Map scm = [:]
    List calls = []
    boolean nested = true
    boolean failPreparation = false
    def node(Closure body) { body() }
    def timeout(Map settings, Closure body) { body() }
    def properties(List settings) { }
    def disableConcurrentBuilds() { 'no-concurrent-builds' }
    def parameters(List settings) { settings }
    def string(Map settings) { settings }
    def choice(Map settings) { settings }
    def booleanParam(Map settings) { settings }
    def checkout(Object source) { calls << [step: 'checkout'] }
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
        assert settings.remote.allowAnyHosts == false
        assert settings.remote.knownHosts == '/tmp/mock-known-hosts'
        if (failPreparation && settings.command.contains('tar -xf')) throw new IllegalStateException('mock preparation failure')
        ''
    }
    def error(String message) { throw new IllegalArgumentException(message) }
}

def base = [CLIENT: 'TEST', ENVIRONMENT: 'DEV', BUILD_IMAGE: true, DEPLOY: true,
            IMAGE_TAG: '', LEGACY_LOCATION: 'CLOUD_CONTAINER', CLOUD_SERVICE: 'Cloud_app',
            CLOUD_CONTAINER: '', FORCE_DEPLOYMENT: false]
def pipeline = new File(args ? args[0] : 'ci_cd/Jenkinsfile')
def configuration = new CompilerConfiguration(scriptBaseClass: PipelineHarness.name)
def runCase = { Map settings, boolean nested, boolean failPreparation = false ->
    def script = new GroovyShell(PipelineHarness.classLoader, new Binding(), configuration).parse(pipeline)
    script.setParams(settings)
    script.setNested(nested)
    script.setFailPreparation(failPreparation)
    script
}

def dev = runCase(base, true)
dev.run()
assert dev.calls.any { it.directory == 'driver-ws-dispacher' }
assert dev.calls.any { it.vault?.contains('kv/reaxium_ci/device_api/TEST_DEV') }
assert dev.calls.any { it.remote?.command?.contains('--env DEV --version 0123456789ab-42 --location CLOUD_CONTAINER --cloud-service Cloud_app') }
assert dev.calls.any { it.stage == 'Test, build and push' }
assert dev.calls.any { it.shell?.contains('git archive') && it.environment.DISPATCHER_PROJECT_DIR == 'driver-ws-dispacher' }

def prod = runCase(base + [ENVIRONMENT: 'PROD', BUILD_IMAGE: false, IMAGE_TAG: 'tested-dev-tag', LEGACY_LOCATION: 'HOST', CLOUD_SERVICE: ''], false)
prod.run()
assert !prod.calls.any { it.stage == 'Test, build and push' }
assert prod.calls.any { it.directory == '.' }
assert prod.calls.any { it.vault?.contains('kv/reaxium_ci/device_api/TEST_PROD') }
assert prod.calls.any { it.remote?.command?.contains('--env PROD --version tested-dev-tag --location HOST') }
assert prod.calls.any { it.shell?.contains('git archive') && it.environment.DISPATCHER_PROJECT_DIR == '.' }

def failed = runCase(base, true, true)
try { failed.run(); assert false: 'Expected preparation failure' } catch (IllegalStateException expected) { }
assert failed.calls.any { it.remote?.command?.startsWith('rm -f ') && it.remote.command.contains('registry/config.json') }
assert failed.calls.any { it.shell == 'rm -f "$KEY_FILE" "$RUNTIME_FILE" "$DEPLOY_ARCHIVE"' }

def invalid = runCase(base + [CLIENT: 'unsafe;command'], true)
try { invalid.run(); assert false: 'Expected invalid client rejection' } catch (IllegalArgumentException expected) { }
assert !invalid.calls.any { it.vault || it.remote || it.upload }
println 'Jenkins control-flow checks passed: nested DEV build/deploy, standalone PROD promotion, secret cleanup, and input validation.'
