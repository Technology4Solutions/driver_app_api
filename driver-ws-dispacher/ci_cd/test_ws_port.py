import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
SERVICE = 'driver-ws-dispacher-test-dev_dispatcher'


class WebSocketPortTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / 'ci_cd').mkdir()
        (self.root / 'bin').mkdir()
        shutil.copy2(ROOT / 'ci_cd/prepare-ws-port.sh', self.root / 'ci_cd/prepare-ws-port.sh')
        docker = self.root / 'bin/docker'
        docker.write_text('''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
root = Path(os.environ['PORT_TEST_ROOT'])
args = sys.argv[1:]
with (root / 'calls').open('a') as stream: stream.write(json.dumps(args)+'\\n')
owner = os.environ.get('PORT_OWNER','')
if args[:2] == ['service','ls']:
    if owner in ('legacy','rust','unrelated','remote'): print('owner-id')
    sys.exit(0)
if args[:2] == ['service','inspect']:
    if '.Spec.Name' not in args[args.index('--format')+1]:
        if os.getenv('RETAIN_MAPPING') or not (root / 'released').exists(): print('8585/tcp/host')
        sys.exit(0)
    if owner in ('legacy','remote'): print('cloud_api|reaxiumapps/school_bus_backend_image:1.0|8585/tcp/host')
    elif owner == 'rust': print('driver-ws-dispacher-test-dev_dispatcher|reaxiumapps/driver-ws-dispacher:1.0|8585/tcp/host')
    else: print('other_app|other/image:1.0|8585/tcp/host')
    sys.exit(0)
if args[0] == 'ps':
    if owner != 'remote': print('local-cloud-task')
    sys.exit(0)
if args[:2] == ['service','update']:
    if '--publish-rm' in args and args[args.index('--publish-rm')+1] == 'target=8585,protocol=tcp,mode=host': (root / 'released').touch()
    if '--publish-add' in args: (root / 'restored').touch()
    sys.exit(0)
sys.exit(8)
''')
        docker.chmod(0o755)
        ss = self.root / 'bin/ss'
        ss.write_text('''#!/usr/bin/env python3
import os
from pathlib import Path
import sys
if any('-H' in arg for arg in sys.argv[1:]): sys.exit(255)
if os.environ.get('FAIL_SS'): sys.exit(1)
print('State Recv-Q Send-Q Local Address:Port Peer Address:Port')
root = Path(os.environ['PORT_TEST_ROOT'])
if os.environ.get('DELAY_RELEASE') and (root / 'released').exists() and not (root / 'socket-checked').exists():
    (root / 'socket-checked').touch()
    print('LISTEN 0 128 0.0.0.0:8585 0.0.0.0:*')
if os.environ.get('PORT_OWNER') == 'standalone': print('LISTEN 0 128 0.0.0.0:8585 0.0.0.0:*')
''')
        ss.chmod(0o755)

    def run_script(self, action, owner='', **extra):
        result = subprocess.run(['bash', str(self.root / 'ci_cd/prepare-ws-port.sh'), action, SERVICE],
                                env=dict(os.environ, PATH=str(self.root / 'bin') + ':' + os.environ['PATH'],
                                         PORT_TEST_ROOT=str(self.root), PORT_OWNER=owner, **extra),
                                capture_output=True, text=True)
        log = self.root / 'calls'
        return result, [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

    def test_available_port_requires_no_mutation(self):
        result, calls = self.run_script('--release')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(any(call[:2] == ['service','update'] for call in calls))

    def test_check_legacy_port_does_not_stop_anything(self):
        result, calls = self.run_script('--check', 'legacy')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(any(call[:2] == ['service','update'] for call in calls))

    def test_release_removes_only_legacy_websocket_mapping(self):
        result, calls = self.run_script('--release', 'legacy')
        self.assertEqual(result.returncode, 0, result.stderr)
        updates = [c for c in calls if c[:2] == ['service','update']]
        self.assertEqual(updates, [['service','update','--update-order','stop-first','--update-parallelism','1','--detach=false','--publish-rm','target=8585,protocol=tcp,mode=host','cloud_api']])
        self.assertEqual((self.root / '.deployment/legacy-ws-service').read_text(), 'cloud_api\n')

    def test_existing_rust_port_is_retained(self):
        result, calls = self.run_script('--release', 'rust')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(any(call[:2] == ['service','update'] for call in calls))

    def test_unrelated_service_is_never_stopped(self):
        result, calls = self.run_script('--release', 'unrelated')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('unrelated', result.stderr)
        self.assertFalse(any(call[:2] == ['service','update'] for call in calls))

    def test_host_listener_is_not_killed(self):
        result, calls = self.run_script('--release', 'standalone')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('still occupied', result.stderr)
        self.assertFalse(any(call[:2] == ['service','update'] for call in calls))

    def test_legacy_service_on_another_host_is_not_modified(self):
        result, calls = self.run_script('--release', 'remote')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('no task on this host', result.stderr)
        self.assertFalse(any(call[:2] == ['service','update'] for call in calls))

    def test_failed_socket_check_does_not_change_legacy_service(self):
        result, calls = self.run_script('--release', 'legacy', FAIL_SS='1')
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(call[:2] == ['service','update'] for call in calls))
        self.assertFalse((self.root / '.deployment/legacy-ws-service').exists())

    def test_waits_for_docker_proxy_cleanup(self):
        result, _ = self.run_script('--release', 'legacy', DELAY_RELEASE='1')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('Waiting for Docker', result.stdout)

    def test_retained_service_mapping_is_reported(self):
        result, _ = self.run_script('--release', 'legacy', RETAIN_MAPPING='1')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('still reserves 8585 in the legacy service specification', result.stderr)

    def test_failed_cutover_can_restore_legacy_port(self):
        result, _ = self.run_script('--release', 'legacy')
        self.assertEqual(result.returncode, 0, result.stderr)
        result, calls = self.run_script('--restore')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(any('--publish-add' in c and 'published=8585,target=8585,protocol=tcp,mode=host' in c for c in calls))
        self.assertFalse((self.root / '.deployment/legacy-ws-service').exists())


if __name__ == '__main__':
    unittest.main()
