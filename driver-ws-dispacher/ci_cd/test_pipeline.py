import importlib.util
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile
import unittest
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('runtime_config', ROOT / 'ci_cd/runtime_config.py')
config = importlib.util.module_from_spec(spec)
spec.loader.exec_module(config)


version_spec = importlib.util.spec_from_file_location('dispatcher_version', ROOT / 'ci_cd/version.py')
version_module = importlib.util.module_from_spec(version_spec)
version_spec.loader.exec_module(version_module)


class VersionTests(unittest.TestCase):
    def test_patch_minor_major(self):
        self.assertEqual(version_module.next_version('1.2.3', 'patch'), '1.2.4')
        self.assertEqual(version_module.next_version('1.2.3', 'minor'), '1.3.0')
        self.assertEqual(version_module.next_version('1.2.3', 'major'), '2.0.0')

    def test_reject_invalid_version_or_increment(self):
        for current, increment in [('01.2.3', 'patch'), ('latest', 'minor'), ('1.2.3', 'other')]:
            with self.assertRaises(ValueError):
                version_module.next_version(current, increment)


class BuildPublicationTests(unittest.TestCase):
    def test_version_changes_only_after_successful_build_and_publication(self):
        for failure, options, expected_version, expected_push, tag in [
            ('build', [], '1.2.3', False, '1.2.4'),
            ('push', [], '1.2.3', True, '1.2.4'),
            ('', [], '1.2.4', True, '1.2.4'),
            ('', ['--dry-run'], '1.2.3', False, '1.2.4'),
            ('', ['-t', 'minor'], '1.3.0', True, '1.3.0'),
            ('', ['-t', 'MAJOR'], '2.0.0', True, '2.0.0'),
        ]:
            with self.subTest(failure=failure, options=options), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                (root / 'ci_cd').mkdir()
                (root / 'build-run').mkdir()
                (root / 'bin').mkdir()
                (root / 'VERSION').write_text('1.2.3\n')
                (root / 'build-run/example.sh').write_text('#!/bin/bash\n')
                shutil.copy2(ROOT / 'ci_cd/build.sh', root / 'ci_cd/build.sh')
                # Simulate the Jenkins agent: only Bash utilities and Docker, no Python.
                for name in ('bash', 'dirname', 'tr'):
                    (root / 'bin' / name).symlink_to(shutil.which(name))
                docker = root / 'bin/docker'
                docker.write_text('''#!/bin/bash
printf '%s\\0' "$@" >> "$PUBLICATION_TEST_ROOT/calls"
printf '\\n' >> "$PUBLICATION_TEST_ROOT/calls"
if [[ "$1" == "$PUBLICATION_FAIL" ]]; then exit 1; fi
''')
                docker.chmod(0o755)
                env = dict(os.environ, PATH=str(root / 'bin'),
                           PUBLICATION_TEST_ROOT=str(root), PUBLICATION_FAIL=failure)
                self.assertIsNone(shutil.which('python3', path=env['PATH']))
                result = subprocess.run(['bash', str(root / 'ci_cd/build.sh'), *options], env=env,
                                        cwd='/tmp', capture_output=True, text=True)
                self.assertEqual(result.returncode == 0, not bool(failure), result.stderr)
                self.assertEqual((root / 'VERSION').read_text().strip(), expected_version)
                calls = [line.rstrip(b'\0').decode().split('\0') for line in (root / 'calls').read_bytes().splitlines()]
                self.assertEqual(any(call[0] == 'push' for call in calls), expected_push)
                self.assertIn('reaxiumapps/driver-ws-dispacher:' + tag, calls[0])


class RuntimeRendererTests(unittest.TestCase):
    def test_renderer_works_without_agent_python_and_preserves_previous_file_on_failure(self):
        for fail in (False, True):
            with self.subTest(fail=fail), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                (root / 'bin').mkdir()
                for name in ('bash', 'dirname', 'mktemp', 'rm', 'chmod', 'mv'):
                    (root / 'bin' / name).symlink_to(shutil.which(name))
                docker = root / 'bin/docker'
                docker.write_text('''#!/bin/bash
printf '%s\\0' "$@" > "$RENDER_TEST_ARGS"
if [[ "$RENDER_FAIL" == 1 ]]; then printf 'partial'; exit 1; fi
printf 'DATABASE_URL=mysql://test:test@mysql/db\\nDISPATCHER_USERNAME=test\\nDISPATCHER_PASSWORD=%s\\n' "$DISPATCHER_PASSWORD"
''')
                docker.chmod(0o755)
                output = root / 'runtime.env'
                output.write_text('previous configuration\n')
                env = dict(os.environ, PATH=str(root / 'bin'), RENDER_TEST_ARGS=str(root / 'args'),
                           RENDER_FAIL='1' if fail else '0', DISPATCHER_PASSWORD='dummy$secret')
                result = subprocess.run(['bash', str(ROOT / 'ci_cd/render-runtime.sh'), str(output)],
                                        cwd='/tmp', env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode == 0, not fail, result.stderr)
                if fail:
                    self.assertEqual(output.read_text(), 'previous configuration\n')
                else:
                    self.assertIn('DISPATCHER_PASSWORD=dummy$secret', output.read_text())
                    self.assertEqual(stat.S_IMODE(output.stat().st_mode), 0o600)
                arguments = (root / 'args').read_bytes().decode().split('\0')
                self.assertIn('none', arguments)
                self.assertIn('DISPATCHER_PASSWORD', arguments)
                self.assertNotIn(env['DISPATCHER_PASSWORD'], arguments)
                self.assertFalse(any(arg.startswith('--mount') for arg in arguments))
                self.assertEqual(list(root.glob('runtime.env.*')), [])


class RuntimeConfigurationTests(unittest.TestCase):
    def bundle(self):
        return {
            'SCHOOL_BUS_DATASOURCE_URL': 'jdbc:mysql://mysql:3306/school_bus?serverTimezone=UTC',
            'SCHOOL_BUS_DATASOURCE_USERNAME': 'db:user',
            'SCHOOL_BUS_DATASOURCE_PASSWORD': 'secret@:/?%$\\',
            'DISPATCHER_USERNAME': 'device-api',
            'DISPATCHER_PASSWORD': "secret$'\"\\",
        }

    def test_reuses_api_database_and_encodes_credentials(self):
        values = config.configuration(self.bundle())
        url = urlsplit(values['DATABASE_URL'])
        self.assertEqual((url.hostname, url.port, url.path), ('mysql', 3306, '/school_bus'))
        self.assertEqual(unquote(url.username), self.bundle()['SCHOOL_BUS_DATASOURCE_USERNAME'])
        self.assertEqual(unquote(url.password), self.bundle()['SCHOOL_BUS_DATASOURCE_PASSWORD'])
        self.assertEqual(url.query, '')
        self.assertEqual(set(values), {'DATABASE_URL', 'DISPATCHER_USERNAME', 'DISPATCHER_PASSWORD'})

    def test_native_database_and_explicit_url(self):
        bundle = self.bundle()
        bundle.update(DB_HOST='::1', DB_PORT='3307', DB_NAME='test db', DB_USER='user', DB_PASSWORD='password')
        self.assertIn('@[::1]:3307/test%20db', config.configuration(bundle)['DATABASE_URL'])
        bundle['DATABASE_URL'] = 'mysql://user:password@mysql/test?ssl-mode=required'
        self.assertEqual(config.configuration(bundle)['DATABASE_URL'], bundle['DATABASE_URL'])

    def test_private_file_preserves_literal_password_and_refuses_overwrite(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'runtime.env'
            config.write_configuration(path, self.bundle())
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
            self.assertIn('DISPATCHER_PASSWORD=' + self.bundle()['DISPATCHER_PASSWORD'] + '\n', path.read_text())
            with self.assertRaises(FileExistsError):
                config.write_configuration(path, self.bundle())

    def test_invalid_configuration_does_not_reveal_values(self):
        for key, value in [('DISPATCHER_USERNAME', 'unsafe:user'), ('DISPATCHER_PASSWORD', 'private\nvalue'),
                           ('SCHOOL_BUS_DATASOURCE_URL', 'bad://private-host/private-db')]:
            bundle = self.bundle()
            bundle[key] = value
            with self.assertRaises(config.ConfigurationError) as failure:
                config.configuration(bundle)
            self.assertNotIn(value, str(failure.exception))
        with self.assertRaises(config.ConfigurationError):
            config.configuration({})


class SwarmConfigurationTests(unittest.TestCase):
    def test_template_and_saved_rollback_preserve_literal_secrets(self):
        if not shutil.which('docker'):
            self.skipTest('Docker CLI is not installed')
        bundle = RuntimeConfigurationTests().bundle()
        settings = config.configuration(bundle)
        env = dict(os.environ, **settings, DISPATCHER_IMAGE='example:test',
                   DISPATCHER_NODE_ID='manager-id', DISPATCHER_NETWORK_ALIAS='dispatcher-test-dev')
        result = subprocess.run(['docker', 'stack', 'config', '-c',
                                 str(ROOT / 'ci_cd/docker-compose.swarm.yml')],
                                env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('replicas: 1', result.stdout)
        self.assertIn('my_reaxium_api_network', result.stdout)
        self.assertIn('node.id == manager-id', result.stdout)
        self.assertIn('published: 8585', result.stdout)
        self.assertIn('mode: host', result.stdout)
        self.assertNotIn('published: 8082', result.stdout)
        self.assertIn('ZMQ_BIND: ""', result.stdout)
        # A saved stack is interpolated a second time on rollback.
        saved = result.stdout.replace('$', '$$')
        restored = subprocess.run(['docker', 'stack', 'config', '-c', '-'],
                                  input=saved, env=os.environ, capture_output=True, text=True)
        self.assertEqual(restored.returncode, 0, restored.stderr)
        self.assertEqual(restored.stdout, result.stdout)


class DeploymentTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.project = self.root / 'project'
        (self.project / 'ci_cd').mkdir(parents=True)
        (self.project / '.deployment').mkdir(mode=0o700)
        for name in ('deploy.sh', 'docker-compose.swarm.yml', 'prepare-ws-port.sh'):
            shutil.copy2(ROOT / 'ci_cd' / name, self.project / 'ci_cd' / name)
        self.password = "dummy$secret'\\$(touch SHOULD_NOT_EXIST)=end"
        (self.project / '.deployment/candidate.env').write_text(
            'DATABASE_URL=mysql://test:test@mysql/db\nDISPATCHER_USERNAME=test\nDISPATCHER_PASSWORD=' + self.password + '\n')
        self.bin = self.root / 'bin'
        self.bin.mkdir()
        ss = self.bin / 'ss'
        ss.write_text('#!/bin/sh\nexit 0\n')
        ss.chmod(0o755)
        docker = self.bin / 'docker'
        docker.write_text('''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
root = Path(os.environ['MOCK_DEPLOY_ROOT'])
args = sys.argv[1:]
with (root / 'calls').open('a') as f:
    f.write(json.dumps({'args':args,'image':os.getenv('DISPATCHER_IMAGE'),'password':os.getenv('DISPATCHER_PASSWORD')})+'\\n')
if args[0] == 'info': print('false' if os.getenv('NOT_MANAGER') else 'true'); sys.exit(0)
if args[:2] == ['node','inspect']: print('manager-id'); sys.exit(0)
if args[:2] == ['network','inspect']: sys.exit(1 if os.getenv('MISSING_NETWORK') else 0)
if args[:2] == ['network','create']: sys.exit(0)
if args[0] == 'pull': sys.exit(1 if os.getenv('FAIL_PULL') else 0)
if args[:2] == ['stack','config']:
    sys.exit(125)  # Production server has no stack config command.
if args[:2] == ['stack','deploy']:
    if '.deployment/previous-stack.yml' in args: (root / 'rollback').touch()
    else: (root / 'deployed').touch()
    sys.exit(1 if os.getenv('FAIL_DEPLOY') and not (root / 'rollback').exists() else 0)
if args[:2] == ['stack','services']: sys.exit(0)
if args[:2] == ['service','ls']: sys.exit(0)
if args[:2] == ['service','inspect']:
    if '--format' not in args:
        sys.exit(0 if ((os.getenv('EXISTING') and not (root / 'removed').exists()) or ((root / 'deployed').exists() and not (root / 'removed').exists())) else 1)
    template = args[args.index('--format')+1]
    if 'UpdateStatus' in template: print('paused' if os.getenv('FAIL_HEALTH') and not (root / 'rollback').exists() else 'completed')
    else: print('reaxiumapps/driver-ws-dispacher:old@sha256:previous')
    sys.exit(0)
if args[:2] == ['service','rm']: (root / 'removed').touch(); sys.exit(0)
if args[:2] == ['service','update']: sys.exit(0)
if args[:2] == ['service','ps']: sys.exit(0)
if args[0] == 'ps': print('candidate-container'); sys.exit(0)
if args[0] == 'inspect': print('healthy'); sys.exit(0)
sys.exit(8)
''')
        docker.chmod(0o755)
        self.environment = dict(os.environ, PATH=str(self.bin) + ':' + os.environ['PATH'], MOCK_DEPLOY_ROOT=str(self.root))

    def tearDown(self):
        self.temporary.cleanup()

    def previous(self):
        (self.project / '.deployment/runtime.env').write_text('DATABASE_URL=mysql://old/db\nDISPATCHER_USERNAME=old\nDISPATCHER_PASSWORD=old$literal\n')
        (self.project / '.deployment/active-stack.yml').write_text('previous stack pinned by digest')

    def run_deploy(self, *arguments, **environment):
        result = subprocess.run(['bash', str(self.project / 'ci_cd/deploy.sh'), '--client', 'TEST', '--env', 'DEV', '--version', 'new', *arguments],
                                env=dict(self.environment, **environment), cwd='/tmp', capture_output=True, text=True)
        calls = self.root / 'calls'
        return result, [json.loads(line) for line in calls.read_text().splitlines()] if calls.exists() else []

    def test_swarm_deploy_has_no_compose_dependency_and_preserves_secrets(self):
        result, calls = self.run_deploy()
        self.assertEqual(result.returncode, 0, result.stderr)
        deploy = next(call for call in calls if call['args'][:2] == ['stack', 'deploy'])
        self.assertIn('--with-registry-auth', deploy['args'])
        self.assertEqual(deploy['args'][-1], 'driver-ws-dispacher-test-dev')
        self.assertEqual(deploy['password'], self.password)
        self.assertFalse(any('compose' in call['args'] for call in calls))
        self.assertNotIn(self.password, result.stdout + result.stderr)
        self.assertFalse((self.project / 'SHOULD_NOT_EXIST').exists())
        self.assertTrue((self.project / '.deployment/runtime.env').exists())
        saved = (self.project / '.deployment/active-stack.yml').read_text()
        self.assertIn('${DISPATCHER_IMAGE', saved)
        self.assertNotIn(self.password, saved)
        self.assertFalse(any(c['args'][:2] == ['stack','config'] for c in calls))
        self.assertFalse((self.project / '.deployment/candidate.env').exists())

    def test_requires_swarm_manager(self):
        result, calls = self.run_deploy(NOT_MANAGER='1')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Swarm manager', result.stderr)
        self.assertEqual(len(calls), 1)

    def test_creates_shared_overlay_if_missing(self):
        result, calls = self.run_deploy(MISSING_NETWORK='1')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(any(call['args'][:2] == ['network','create'] and '--attachable' in call['args'] for call in calls))

    def test_health_failure_restores_previous_digest_stack_and_runtime(self):
        self.previous()
        result, calls = self.run_deploy(EXISTING='1', FAIL_HEALTH='1')
        self.assertNotEqual(result.returncode, 0)
        deploys = [c for c in calls if c['args'][:2] == ['stack','deploy']]
        self.assertEqual(len(deploys), 2)
        self.assertIn('.deployment/previous-stack.yml', deploys[1]['args'])
        self.assertIn('never', deploys[1]['args'])
        self.assertIn('DISPATCHER_PASSWORD=old$literal', (self.project / '.deployment/runtime.env').read_text())
        self.assertEqual(deploys[1]['image'], 'reaxiumapps/driver-ws-dispacher:old@sha256:previous')
        self.assertEqual(deploys[1]['password'], 'old$literal')
        self.assertIn('restored', result.stderr)

    def test_failed_first_deployment_removes_only_dispatcher_service(self):
        result, calls = self.run_deploy(FAIL_HEALTH='1')
        self.assertNotEqual(result.returncode, 0)
        removed = [c for c in calls if c['args'][:2] == ['service','rm']]
        self.assertEqual(len(removed), 1)
        self.assertEqual(removed[0]['args'][-1], 'driver-ws-dispacher-test-dev_dispatcher')

    def test_pull_failure_does_not_change_running_service(self):
        result, calls = self.run_deploy(FAIL_PULL='1')
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(c['args'][:2] in (['stack','deploy'], ['service','rm']) for c in calls))

    def test_application_only_requires_existing_dispatcher(self):
        result, calls = self.run_deploy('--app')
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(c['args'][0] == 'pull' for c in calls))

    def test_clean_deployment_removes_only_dispatcher_after_pull(self):
        self.previous()
        result, calls = self.run_deploy('--clean', EXISTING='1')
        self.assertEqual(result.returncode, 0, result.stderr)
        pull = next(i for i,c in enumerate(calls) if c['args'][0] == 'pull')
        remove = next(i for i,c in enumerate(calls) if c['args'][:2] == ['service','rm'])
        deploy = next(i for i,c in enumerate(calls) if c['args'][:2] == ['stack','deploy'])
        self.assertLess(pull, remove)
        self.assertLess(remove, deploy)

    def test_force_recreates_dispatcher_task(self):
        result, calls = self.run_deploy('--force')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(any(c['args'][:2] == ['service','update'] and '--force' in c['args'] for c in calls))

    def test_failed_stack_update_restores_previous_deployment(self):
        self.previous()
        result, calls = self.run_deploy(EXISTING='1', FAIL_DEPLOY='1')
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(any('.deployment/previous-stack.yml' in c['args'] for c in calls))
        self.assertIn('restored', result.stderr)

    def test_missing_rollback_config_fails_before_pull(self):
        result, calls = self.run_deploy(EXISTING='1')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('saved runtime configuration', result.stderr)
        self.assertFalse(any(c['args'][0] == 'pull' for c in calls))

    def test_invalid_target_is_rejected_before_docker(self):
        result, calls = self.run_deploy('--env', 'INVALID')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(calls, [])


if __name__ == '__main__':
    unittest.main()
