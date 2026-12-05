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


class ComposeConfigurationTests(unittest.TestCase):
    def test_raw_secrets_and_network_modes(self):
        if not shutil.which('docker'):
            self.skipTest('Docker Compose is not installed')
        available = subprocess.run(['docker', 'compose', 'version'], capture_output=True)
        if available.returncode:
            self.skipTest('Docker Compose is not installed')
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'runtime.env'
            bundle = RuntimeConfigurationTests().bundle()
            config.write_configuration(path, bundle)
            for mode in ('host', 'container:cloud-id'):
                env = dict(os.environ, DISPATCHER_IMAGE='reaxiumapps/driver-ws-dispacher:test',
                           DISPATCHER_NETWORK_MODE=mode, RUNTIME_ENV_FILE=str(path))
                result = subprocess.run(['docker', 'compose', '--env-file', '/dev/null', '-f',
                                         str(ROOT / 'ci_cd/compose.deploy.yaml'), 'config', '--format', 'json'],
                                        env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                service = json.loads(result.stdout)['services']['dispatcher']
                self.assertEqual(service['network_mode'], mode)
                self.assertFalse(service.get('ports'))
                # Canonical Compose output escapes $ for a safe round trip through YAML.
                self.assertEqual(service['environment']['DISPATCHER_PASSWORD'].replace('$$', '$'), bundle['DISPATCHER_PASSWORD'])
                self.assertEqual(service['environment']['DATABASE_URL'], config.configuration(bundle)['DATABASE_URL'])


class DeploymentTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.project = self.root / 'project'
        (self.project / 'ci_cd').mkdir(parents=True)
        (self.project / '.deployment').mkdir(mode=0o700)
        for name in ('deploy.sh', 'compose.deploy.yaml'):
            shutil.copy2(ROOT / 'ci_cd' / name, self.project / 'ci_cd' / name)
        (self.project / '.deployment/candidate.env').write_text('DATABASE_URL=mysql://test:test@mysql/db\n')
        self.bin = self.root / 'bin'
        self.bin.mkdir()
        docker = self.bin / 'docker'
        docker.write_text('''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
root = Path(os.environ['MOCK_DEPLOY_ROOT'])
args = sys.argv[1:]
with (root / 'calls').open('a') as f:
    f.write(json.dumps({'args':args,'image':os.getenv('DISPATCHER_IMAGE'),'network':os.getenv('DISPATCHER_NETWORK_MODE'),'config':os.getenv('RUNTIME_ENV_FILE')})+'\\n')
if args[:2] == ['compose','version']: print('Docker Compose version v2.30.0'); sys.exit(0)
if args[0] == 'ps': print('cloud-task'); sys.exit(0)
if args[0] == 'inspect':
    template = args[args.index('--format')+1]
    if template == '{{.State.Running}}': print('true')
    elif template == '{{.Id}}': print('cloud-id')
    elif template == '{{.Image}}': print('sha256:oldimage')
    sys.exit(0)
if args[0] == 'pull':
    sys.exit(1 if os.getenv('FAIL_PULL') else 0)
if args[0] == 'compose':
    if 'config' in args: sys.exit(0)
    if 'ps' in args and '-q' in args and os.getenv('EXISTING'): print('old-rust')
    if 'up' in args and os.getenv('FAIL_UP') and os.getenv('DISPATCHER_IMAGE','').endswith(':new'): sys.exit(1)
    sys.exit(0)
sys.exit(8)
''')
        docker.chmod(0o755)
        self.environment = dict(os.environ, PATH=str(self.bin) + ':' + os.environ['PATH'], MOCK_DEPLOY_ROOT=str(self.root))

    def tearDown(self):
        self.temporary.cleanup()

    def run_deploy(self, *arguments, **environment):
        env = dict(self.environment, **environment)
        result = subprocess.run(['bash', str(self.project / 'ci_cd/deploy.sh'), '--client', 'TEST', '--env', 'DEV', '--version', 'new', *arguments],
                                env=env, cwd='/tmp', capture_output=True, text=True)
        calls = self.root / 'calls'
        return result, [json.loads(line) for line in calls.read_text().splitlines()] if calls.exists() else []

    def test_cloud_namespace_and_existing_ports_are_preserved(self):
        result, calls = self.run_deploy('--cloud-service', 'Cloud_app')
        self.assertEqual(result.returncode, 0, result.stderr)
        up = next(call for call in calls if 'up' in call['args'])
        self.assertEqual(up['network'], 'container:cloud-id')
        self.assertIn('--wait', up['args'])
        self.assertFalse(any('stop' in call['args'] for call in calls))
        self.assertTrue((self.project / '.deployment/runtime.env').exists())
        self.assertFalse((self.project / '.deployment/candidate.env').exists())

    def test_host_mode(self):
        result, calls = self.run_deploy('--location', 'HOST')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(next(call for call in calls if 'up' in call['args'])['network'], 'host')

    def test_health_failure_rolls_back_image_and_configuration(self):
        (self.project / '.deployment/runtime.env').write_text('DATABASE_URL=mysql://old:old@mysql/db\n')
        result, calls = self.run_deploy('--location', 'HOST', EXISTING='1', FAIL_UP='1')
        self.assertNotEqual(result.returncode, 0)
        up = [call for call in calls if 'up' in call['args']]
        self.assertEqual([call['image'] for call in up], ['reaxiumapps/driver-ws-dispacher:new', 'sha256:oldimage'])
        self.assertTrue(up[1]['config'].endswith('previous.env'))
        self.assertEqual((self.project / '.deployment/runtime.env').read_text(), 'DATABASE_URL=mysql://old:old@mysql/db\n')

    def test_failed_first_deployment_stops_only_new_rust_container(self):
        result, calls = self.run_deploy('--location', 'HOST', FAIL_UP='1')
        self.assertNotEqual(result.returncode, 0)
        stopped = [call for call in calls if 'stop' in call['args']]
        self.assertEqual(len(stopped), 1)
        self.assertEqual(stopped[0]['args'][-1], 'dispatcher')

    def test_pull_failure_does_not_change_running_container(self):
        result, calls = self.run_deploy('--location', 'HOST', FAIL_PULL='1')
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any('up' in call['args'] or 'stop' in call['args'] for call in calls))

    def test_invalid_target_is_rejected_before_docker(self):
        result, calls = self.run_deploy('--env', 'INVALID')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(calls, [])


if __name__ == '__main__':
    unittest.main()
