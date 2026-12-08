#!/usr/bin/env python3
"""Native defaults and application routes against private WirePlumber and inert nodes."""
from contextlib import ExitStack
import json
import fcntl
import os
from pathlib import Path
import shlex
import signal
import subprocess
import sys
import tempfile
import time

from client import Client

ROOT = Path(__file__).resolve().parents[2]
BINARY = Path(sys.argv[1]).resolve()


def stop(process):
    if process.stdout is not None:
        try:
            process.stdout.close()
        except OSError:
            pass
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)


with tempfile.TemporaryDirectory(prefix='audio-routing-') as temporary, ExitStack() as cleanup:
    work = Path(temporary)
    log = cleanup.enter_context((work/'runtime.log').open('w+'))
    env = {key: os.environ[key] for key in ('PATH', 'LANG') if key in os.environ}
    env.update(HOME=temporary, XDG_RUNTIME_DIR=temporary, PIPEWIRE_RUNTIME_DIR=temporary,
               PIPEWIRE_REMOTE='audio-test', XDG_CONFIG_HOME=str(work/'config'),
               XDG_STATE_HOME=str(work/'state'), XDG_CACHE_HOME=str(work/'cache'),
               AUDIO_CONTROL_PRIVATE_RUNTIME_DIR=temporary,
               DBUS_SESSION_BUS_ADDRESS='unix:path='+str(work/'bus'),
               DBUS_SYSTEM_BUS_ADDRESS='unix:path='+str(work/'bus'),
               WIREPLUMBER_CONFIG_DIR='/usr/share/wireplumber',
               PULSE_SERVER='unix:'+str(work/'pulse/native'), PULSE_RUNTIME_PATH=str(work/'pulse'))
    bus = work/'bus.conf'
    bus.write_text('<busconfig><type>session</type><listen>unix:path='+str(work/'bus')+'</listen>'
        '<auth>EXTERNAL</auth><policy context="default"><allow send_destination="*"/>'
        '<allow receive_sender="*"/><allow own="*"/></policy></busconfig>')
    config = work/'pipewire.conf'
    fixture = (ROOT/'test/fixtures/pipewire.conf').read_text()
    fixture = fixture.replace('context.spa-libs = {', 'context.spa-libs = {\n    audiotestsrc = audiotestsrc/libspa-audiotestsrc')
    fixture = fixture.replace('factory.name = support.null-audio-sink\n        node.name = audio_test_input', 'factory.name = audiotestsrc\n        node.name = audio_test_input')
    fixture = fixture.replace('media.class = Audio/', 'node.virtual = false\n        device.class = sound\n        priority.session = 1000\n        media.class = Audio/')
    fixture = fixture.replace('    { factory = metadata args = { metadata.name = default } }\n', '')
    fixture = fixture.split('    { factory = adapter args = {\n        factory.name = support.null-audio-sink\n        node.name = audio_test_playback')[0]
    endpoints = fixture[fixture.index('    { factory = adapter args = {'):]
    config.write_text(fixture + endpoints.split('    { factory = adapter args = {\n        factory.name = audiotestsrc')[0].replace('audio_test_output', 'audio_test_third_output') + endpoints.replace('audio_test_output', 'audio_test_other_output').replace('audio_test_input', 'audio_test_other_input') + ']\n')

    def launch(command, environment=env):
        process = subprocess.Popen(command, env=environment, stdout=log, stderr=log)
        cleanup.callback(stop, process)
        return process

    def until(predicate):
        deadline = time.monotonic()+10
        while time.monotonic() < deadline:
            if predicate(): return
            time.sleep(.05)
        raise AssertionError('Private routing condition exceeded its deadline')

    def run(*command):
        output = subprocess.check_output(command, env=env, text=True, stderr=log, timeout=5)
        log.write('Command: '+repr(command)+'\n'+output+'\n')
        log.flush()
        return output

    client = None
    try:
        launch(['dbus-daemon', '--nofork', '--config-file='+str(bus)])
        until(lambda: (work/'bus').exists())
        pw = launch(['pipewire', '-c', str(config)])
        until(lambda: (work/'audio-test').exists())
        wp = launch(['wireplumber', '--profile', 'policy'])
        (work/'pulse').mkdir()
        launch(['pipewire-pulse'])
        until(lambda: (work/'pulse/native').exists())
        (work/'empty-path').mkdir()
        backend = launch([str(BINARY)], dict(env, PATH=str(work/'empty-path')))
        path = work/'omarchy-audio-control/backend.sock'
        until(path.exists)
        client = Client(path)
        cleanup.callback(client.close)
        client.request('state.subscribe')
        state = client.wait_state(lambda s: s.get('graphReady') and
            '0:default.audio.sink' in s.get('metadata', {}).get('default', {}))

        def node(name):
            client.request('health')
            return next(n for n in client.state['nodes'] if n['name'] == name)

        def identity(name):
            n = node(name)
            return dict(generation=client.state['generation'], id=n['id'], serial=n['serial'])

        def default(direction):
            client.request('health')
            key = '0:default.audio.'+('sink' if direction == 'playback' else 'source')
            return json.loads(client.state['metadata']['default'][key]['value'])['name']

        def select(name, previous=None):
            endpoint = node(name)
            key = '0:default.audio.'+('sink' if endpoint['properties']['media.class'] == 'Audio/Sink' else 'source')
            result = client.request('default.set', dict(identity=identity(name), previous=previous))
            client.wait_state(lambda s: json.loads(s['metadata']['default'][key]['value'])['name'] == name)
            return result

        def route(name, target, mode='override'):
            stream, endpoint = identity(name), identity(target)
            direction = 'playback' if node(name)['properties']['media.class'] == 'Stream/Output/Audio' else 'recording'
            result = client.request('route.set', dict(identity=stream, target=endpoint, mode=mode))
            client.wait_state(lambda s: s.get('routes',{}).get(direction,{}).get(stream['serial'])
                              == dict(target=endpoint['serial'], mode=mode))
            return result

        def linked(name, destination):
            client.request('health')
            nodes = {n['name']:n for n in client.state['nodes']}
            if name not in nodes or destination not in nodes: return False
            a, b = nodes[name], nodes[destination]
            return any({l['inputNode'],l['outputNode']} == {a['id'],b['id']} and l['state'] in ('Active','Paused')
                       for l in client.state['links'])

        def start_stream(name, record=False, extra=''):
            if name == 'test_follow':
                return launch(['pacat', '--playback', '--raw', '--rate=48000', '--channels=2',
                               '--format=s16le', '--property=node.name='+name,
                               '--property=application.name='+name, '/dev/zero'])
            command = ['pw-record' if record else 'pw-play', '--raw', '--rate=48000', '--channels=1' if record else '--channels=2',
                       '--format=s16', '--properties=node.name='+name+' application.name='+name+' '+extra,
                       '/dev/null' if record else '/dev/zero']
            return launch(command)

        def rejected(method, params, codes):
            reply = client.response(client.send(method, params))
            assert reply.get('error', {}).get('code') in codes, reply
            return reply

        assert select('audio_test_output')['outcome'] == 'applied'
        assert select('audio_test_input')['outcome'] == 'applied'
        follow = start_stream('test_follow')
        pinned = start_stream('test_pinned')
        recorder = start_stream('test_record', True)
        until(lambda: linked('test_follow', 'audio_test_output') and linked('test_pinned', 'audio_test_output')
              and linked('test_record', 'audio_test_input'))
        assert route('test_pinned', 'audio_test_output')['outcome'] == 'applied'
        meter = launch(['pw-record', '--raw', '--rate=48000', '--channels=2', '--format=f32',
                        '--target='+node('test_follow')['serial'],
                        '--properties=node.name=test_meter media.category=Monitor stream.monitor=true',
                        '/dev/null'])
        until(lambda: linked('test_follow', 'test_meter'))
        for muted in (True, False):
            assert client.request('audio.mute_all', dict(generation=client.state['generation'],
                                                         muted=muted))['outcome'] == 'applied'
            assert node('audio_test_output')['audio']['muted'] is muted
            assert node('test_follow')['audio']['muted'] is False, 'Peak meter caused a per-app mute'
        old = identity('audio_test_output')
        assert select('audio_test_other_output', old)['outcome'] == 'applied'
        assert default('playback') == 'audio_test_other_output'
        assert linked('test_follow', 'audio_test_other_output') and linked('test_pinned', 'audio_test_output')
        following = node('test_follow')['serial']
        client.wait_state(lambda s: s['routes']['playback'].get(following,{}).get('mode') == 'default')
        rejected('default.set', dict(identity=identity('audio_test_output'), previous=old), {'conflict'})
        rejected('default.set', dict(identity=dict(old, serial='stale')), {'stale_node'})
        output = node('audio_test_output')
        compat = dict(direction='output', id=output['id'], name=output['name'],
                      previous='audio_test_other_output')
        rejected('default.compat', dict(compat, previous='audio_test_output'), {'conflict'})
        rejected('default.compat', dict(compat, name='stale_name'), {'conflict'})
        rejected('default.compat', dict(compat, direction='input'), {'conflict'})
        assert client.request('default.compat', compat)['outcome'] == 'applied'
        client.wait_state(lambda s: json.loads(s['metadata']['default']['0:default.audio.sink']['value'])['name'] == 'audio_test_output')
        assert linked('test_follow', 'audio_test_output') and linked('test_pinned', 'audio_test_output')
        assert select('audio_test_other_output')['outcome'] == 'applied'
        run(str(ROOT/'scripts/audio-output-set-default'), str(output['id']),
            output['name'], 'audio_test_other_output')
        client.wait_state(lambda s: json.loads(s['metadata']['default']['0:default.audio.sink']['value'])['name'] == 'audio_test_output')
        assert select('audio_test_other_output')['outcome'] == 'applied'
        input_node = node('audio_test_input')
        run(str(ROOT/'scripts/audio-input-set-default'), str(input_node['id']), input_node['name'])
        rejected('route.set', dict(identity=identity('test_follow'), target=identity('audio_test_input'), mode='override'), {'invalid_target'})
        rejected('route.set', dict(identity=identity('test_follow'), target=old, mode='default'), {'conflict'})
        assert route('test_pinned', 'audio_test_other_output', 'default')['outcome'] == 'applied'
        assert select('audio_test_output')['outcome'] == 'applied'
        until(lambda: linked('test_follow', 'audio_test_output') and linked('test_pinned', 'audio_test_output'))
        assert route('test_follow', 'audio_test_other_output')['outcome'] == 'applied'
        assert route('test_follow', 'audio_test_output', 'default')['outcome'] == 'applied'
        assert linked('test_follow', 'test_meter')
        assert node('test_meter')['serial'] not in client.state['routes']['recording']
        stop(meter)
        client.wait_state(lambda s: all(n['name'] != 'test_meter' for n in s['nodes']))
        print('PASS: live monitor taps preserve default switching and explicit/follow-default routes', flush=True)
        print('PASS: default followers move; explicit routes stay pinned; default mode clears the pin; stale requests fail', flush=True)

        static = launch(['pw-loopback',
            '--capture-props=node.name=test_static_capture target.object=audio_test_input',
            '--playback-props=node.name=test_static application.name=test_static target.object=audio_test_output'])
        until(lambda: linked('test_static', 'audio_test_output'))
        assert node('test_static')['properties'].get('target.object') == 'audio_test_output', node('test_static')
        static_serial = node('test_static')['serial']
        assert client.state['routes']['playback'][static_serial]['mode'] == 'override', client.state['metadata']['default']
        assert select('audio_test_other_output')['outcome'] == 'applied'
        assert linked('test_static', 'audio_test_output') and linked('test_follow', 'audio_test_other_output')
        assert route('test_static', 'audio_test_other_output', 'default')['outcome'] == 'applied'
        assert select('audio_test_output')['outcome'] == 'applied'
        assert linked('test_static', 'audio_test_output')
        stop(static)
        client.wait_state(lambda s: all(n['name'] != 'test_static' for n in s['nodes']))
        print('PASS: application-declared targets stay pinned until the user selects follow-default', flush=True)

        assert select('audio_test_other_input')['outcome'] == 'applied'
        assert linked('test_record', 'audio_test_other_input')
        assert route('test_record', 'audio_test_input')['outcome'] == 'applied'
        assert select('audio_test_input')['outcome'] == 'applied'
        assert select('audio_test_other_input')['outcome'] == 'applied'
        assert linked('test_record', 'audio_test_input')
        assert route('test_record', 'audio_test_other_input', 'default')['outcome'] == 'applied'
        assert linked('test_record', 'audio_test_other_input')
        print('PASS: input defaults and recording routes preserve explicit/default behavior', flush=True)

        assert route('test_pinned', 'audio_test_other_output')['outcome'] == 'applied'
        stop(pinned)
        client.wait_state(lambda s: all(n['name'] != 'test_pinned' for n in s['nodes']))
        pinned = start_stream('test_pinned')
        until(lambda: linked('test_pinned', 'audio_test_other_output'))
        print('PASS: WirePlumber restores a manual application route when its stream is recreated', flush=True)

        stream_state = work/'state/wireplumber/stream-properties'
        default_state = work/'state/wireplumber/default-nodes'
        until(lambda: stream_state.exists() and 'test_pinned' in stream_state.read_text()
              and default_state.exists() and 'audio_test_other_input' in default_state.read_text())
        for process in (follow, pinned, recorder): stop(process)
        stop(wp)
        client.wait_state(lambda s: not s.get('metadata', {}).get('default'))
        wp = launch(['wireplumber', '--profile', 'policy'])
        client.wait_state(lambda s: '0:default.audio.source' in s.get('metadata', {}).get('default', {}))
        assert default('playback') == 'audio_test_output' and default('recording') == 'audio_test_other_input'
        follow = start_stream('test_follow')
        pinned = start_stream('test_pinned')
        recorder = start_stream('test_record', True)
        until(lambda: linked('test_follow', 'audio_test_output') and linked('test_pinned', 'audio_test_other_output')
              and linked('test_record', 'audio_test_other_input'))
        print('PASS: saved defaults and application routes survive a WirePlumber restart', flush=True)

        with (work/'omarchy-audio-mutation.lock').open('r+') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            client.request('rules.set_app', dict(app='test_follow', direction='playback', target='audio_test_other_output'))
            time.sleep(5.5)
            assert linked('test_follow', 'audio_test_output')
            fcntl.flock(lock, fcntl.LOCK_UN)
        follow_serial, other_serial = node('test_follow')['serial'], node('audio_test_other_output')['serial']
        client.wait_state(lambda s: s.get('routes',{}).get('playback',{}).get(follow_serial,{}).get('target') == other_serial)
        until(lambda: linked('test_follow', 'audio_test_other_output'))
        assert route('test_follow', 'audio_test_output')['outcome'] == 'applied'
        assert any(r['app'] == 'test_follow' and r['target'] == 'audio_test_output' for r in client.state['stores']['rules']['appRules'])
        assert route('test_follow', 'audio_test_output', 'default')['outcome'] == 'applied'
        assert all(r['app'] != 'test_follow' for r in client.state['stores']['rules']['appRules'])
        print('PASS: automatic rules use native routing; manual changes update or remove existing rules', flush=True)

        # Finding 3: deleting a saved rule (Advanced "Follow default") must clear
        # WirePlumber's stream override both for live applications and when an
        # offline application next appears.
        assert default('playback') == 'audio_test_output'
        client.request('rules.set_app', dict(app='test_follow', direction='playback', target='audio_test_other_output'))
        until(lambda: linked('test_follow', 'audio_test_other_output'))
        assert client.request('rules.delete_app', dict(app='test_follow', direction='playback'))['outcome'] == 'applied'
        assert all(r['app'] != 'test_follow' for r in client.state['stores']['rules']['appRules'])
        until(lambda: linked('test_follow', 'audio_test_output'))
        follow_serial = node('test_follow')['serial']
        client.wait_state(lambda s: s.get('routes', {}).get('playback', {}).get(follow_serial, {}).get('mode') == 'default')
        stop(follow)
        client.wait_state(lambda s: all(n['name'] != 'test_follow' for n in s['nodes']))
        follow = start_stream('test_follow')
        until(lambda: linked('test_follow', 'audio_test_output'))
        assert select('audio_test_other_output')['outcome'] == 'applied'
        until(lambda: linked('test_follow', 'audio_test_other_output'))
        assert select('audio_test_output')['outcome'] == 'applied'
        until(lambda: linked('test_follow', 'audio_test_output'))

        # Offline rule deletion: pin while live, stop app, delete rule while offline,
        # recreate app, verify automation clears the pin and future defaults follow.
        client.request('rules.set_app', dict(app='test_follow', direction='playback', target='audio_test_other_output'))
        until(lambda: linked('test_follow', 'audio_test_other_output'))
        stop(follow)
        client.wait_state(lambda s: all(n['name'] != 'test_follow' for n in s['nodes']))
        assert client.request('rules.delete_app', dict(app='test_follow', direction='playback'))['outcome'] == 'applied'
        follow = start_stream('test_follow')
        until(lambda: linked('test_follow', 'audio_test_output'))
        follow_serial = node('test_follow')['serial']
        client.wait_state(lambda s: s.get('routes', {}).get('playback', {}).get(follow_serial, {}).get('mode') == 'default'
                          and not s['stores']['rules'].get('pendingDefaultRoutes'))
        stop(follow)
        client.wait_state(lambda s: all(n['name'] != 'test_follow' for n in s['nodes']))
        follow = start_stream('test_follow')
        until(lambda: linked('test_follow', 'audio_test_output'))
        assert select('audio_test_other_output')['outcome'] == 'applied'
        until(lambda: linked('test_follow', 'audio_test_other_output'))
        assert select('audio_test_output')['outcome'] == 'applied'
        until(lambda: linked('test_follow', 'audio_test_output'))
        print('PASS: deleting a saved rule clears WirePlumber pins for both live and offline applications', flush=True)

        prefs = work/'config/omarchy/audio-preferences.json'
        saved = prefs.read_bytes()
        prefs.write_text('{broken')
        rejected('default.set', dict(identity=identity('audio_test_other_output')), {'invalid_store'})
        assert default('playback') == 'audio_test_output'
        prefs.write_bytes(saved)
        rules = work/'config/omarchy/audio-rules.json'
        saved_rules = rules.read_bytes()
        rules.write_text('{broken')
        rejected('route.set', dict(identity=identity('test_follow'), target=identity('audio_test_other_output'), mode='override'), {'invalid_store'})
        assert linked('test_follow', 'audio_test_output')
        rules.write_bytes(saved_rules)
        prefs_lock = prefs.with_name(prefs.name+'.lock')
        prefs_lock.unlink()
        prefs_lock.symlink_to(work/'unused-lock')
        assert select('audio_test_other_output')['outcome'] == 'persistence_failed'
        assert default('playback') == 'audio_test_other_output' and prefs.read_bytes() == saved
        prefs_lock.unlink()
        assert select('audio_test_output')['outcome'] == 'applied'
        client.request('rules.set_app', dict(app='test_follow', direction='playback', target='audio_test_output'))
        saved_rules = rules.read_bytes()
        rules_lock = rules.with_name(rules.name+'.lock')
        rules_lock.unlink()
        rules_lock.symlink_to(work/'unused-rule-lock')
        assert route('test_follow', 'audio_test_other_output')['outcome'] == 'persistence_failed'
        assert linked('test_follow', 'audio_test_other_output') and rules.read_bytes() == saved_rules
        rules_lock.unlink()
        assert route('test_follow', 'audio_test_output', 'default')['outcome'] == 'applied'
        print('PASS: invalid stores block audio changes; failed saves report applied defaults/routes without overwriting settings', flush=True)

        for app, invalid_rules in [('test_corrupt_rules', '{broken'),
                                   ('test_future_rules', '{"version":2,"appRules":[]}')]:
            client.request('rules.set_app', dict(app=app, direction='playback', target='audio_test_other_output'))
            saved_rules = rules.read_bytes()
            rules.write_text(invalid_rules)
            stale = client.wait_state(lambda s: 'rules' in s['storeErrors'])
            assert any(r['app'] == app for r in stale['stores']['rules']['appRules'])
            player = start_stream(app)
            until(lambda: linked(app, 'audio_test_output'))
            time.sleep(1.2)
            assert linked(app, 'audio_test_output'), 'Applied a rule from the unreadable store'
            rules.write_bytes(saved_rules)
            client.wait_state(lambda s: 'rules' not in s['storeErrors'])
            until(lambda: linked(app, 'audio_test_other_output'))
            stop(player)
        print('PASS: unreadable rules pause automatic routes until the same document is restored', flush=True)

        run('pw-metadata', '-n', 'sm-settings', '0', 'linking.allow-moving-streams', 'false', 'Spa:String:JSON')
        client.wait_state(lambda s: s['metadata']['sm-settings']['0:linking.allow-moving-streams']['value'] == 'false')
        rejected('route.set', dict(identity=identity('test_follow'), target=identity('audio_test_other_output'), mode='override'), {'unsupported'})
        assert linked('test_follow', 'audio_test_output')
        run('pw-metadata', '-n', 'sm-settings', '0', 'linking.allow-moving-streams', 'true', 'Spa:String:JSON')
        client.wait_state(lambda s: s['metadata']['sm-settings']['0:linking.allow-moving-streams']['value'] == 'true')
        result = client.request('scene.apply', dict(scene=dict(name='Other devices', defaults=dict(output='audio_test_other_output', input='audio_test_input'))))
        assert result['outcome'] == 'applied' and result['applied'] == 2, result
        assert default('playback') == 'audio_test_other_output' and default('recording') == 'audio_test_input'
        assert linked('test_follow', 'audio_test_other_output') and linked('test_record', 'audio_test_input')
        print('PASS: routing respects WirePlumber movement policy; scene defaults share native selection', flush=True)

        # A sink monitor can be the current source, even though the UI must
        # only offer real capture endpoints as the next default.
        stop(recorder)
        client.wait_state(lambda s: all(n['name'] != 'test_record' for n in s['nodes']))
        run('pw-metadata', '-n', 'default', '0', 'default.configured.audio.source', '{"name":"audio_test_output"}', 'Spa:String:JSON')
        until(lambda: default('recording') == 'audio_test_output')
        assert select('audio_test_input')['outcome'] == 'applied'
        assert default('recording') == 'audio_test_input'
        module = start_stream('test_module', extra='pulse.module.id=42')
        client.wait_state(lambda s: any(n['name'] == 'test_module' for n in s['nodes']))
        rejected('route.set', dict(identity=identity('test_module'), target=identity('audio_test_output'), mode='override'), {'invalid_target'})
        assert node('test_module')['serial'] not in client.state['routes']['playback']
        stop(module)
        print('PASS: capture selection can leave a sink monitor; module-owned streams reject application routes', flush=True)

        # Finding 1: master mute must silence a recorder pinned to a non-default
        # tone microphone and drive master/recording indicators from confirmed state.
        assert default('recording') == 'audio_test_input'
        tone_capture = subprocess.Popen(
            ['pw-record', '--raw', '--rate=48000', '--channels=1', '--format=s16',
             '--target=audio_test_other_input',
             '--properties=node.name=test_pinned_tone application.name=test_pinned_tone', '-'],
            env=env, stdout=subprocess.PIPE, stderr=log)
        cleanup.callback(stop, tone_capture)
        def read_exact(stream, size):
            chunks = bytearray()
            while len(chunks) < size:
                part = stream.read(size - len(chunks))
                if not part:
                    raise AssertionError('Tone recorder stopped unexpectedly')
                chunks.extend(part)
            return bytes(chunks)
        until(lambda: linked('test_pinned_tone', 'audio_test_other_input'))
        # Ensure live signal arrives from the second tone source before muting.
        before_mute = b''
        for _ in range(5):
            before_mute = read_exact(tone_capture.stdout, 9600)
            if any(before_mute):
                break
        assert any(before_mute), 'Expected non-silent tone before master mute'
        # Muting only the default devices must leave master audible and recording unmuted.
        client.request('node.level', dict(identity=identity('audio_test_other_output'), muted=True))
        client.request('node.level', dict(identity=identity('audio_test_input'), muted=True))
        client.wait_state(lambda s: s.get('master', {}).get('anyAudible') is True
                          and s.get('master', {}).get('recordingMuted') is False)
        # Master mute covers all active playback and recording destinations.
        assert client.request('audio.mute_all', dict(generation=client.state['generation'], muted=True))['outcome'] == 'applied'
        client.wait_state(lambda s: s.get('master', {}).get('anyAudible') is False
                          and s.get('master', {}).get('recordingMuted') is True)
        assert node('audio_test_other_input')['audio']['muted'] is True
        # Drain buffered audio already in flight, then assert pure silence.
        _ = read_exact(tone_capture.stdout, 9600 * 4)
        after_mute = read_exact(tone_capture.stdout, 9600)
        nonzero = sum(1 for byte in after_mute if byte != 0)
        assert nonzero == 0, f'Pinned second microphone stayed live after master mute ({nonzero}/9600 nonzero bytes)'
        assert client.request('audio.mute_all', dict(generation=client.state['generation'], muted=False))['outcome'] == 'applied'
        client.wait_state(lambda s: s.get('master', {}).get('anyAudible') is True
                          and s.get('master', {}).get('recordingMuted') is False)
        after_unmute = b''
        for _ in range(5):
            after_unmute = read_exact(tone_capture.stdout, 9600)
            if any(after_unmute):
                break
        assert any(after_unmute), 'Expected tone to resume after master unmute'
        # Input-scoped mute silences pinned recording microphones while leaving outputs audible.
        assert client.request('audio.mute_all', dict(generation=client.state['generation'], muted=True, scope='inputs'))['outcome'] == 'applied'
        client.wait_state(lambda s: s.get('master', {}).get('recordingMuted') is True
                          and s.get('master', {}).get('anyAudible') is True)
        assert node('audio_test_other_input')['audio']['muted'] is True
        assert node('audio_test_other_output')['audio']['muted'] is False
        assert client.request('audio.mute_all', dict(generation=client.state['generation'], muted=False, scope='inputs'))['outcome'] == 'applied'
        client.wait_state(lambda s: s.get('master', {}).get('recordingMuted') is False)
        # With two recording apps on one microphone, muting one app individually
        # must survive a bar microphone mute/unmute cycle.
        second_capture = subprocess.Popen(
            ['pw-record', '--raw', '--rate=48000', '--channels=1', '--format=s16',
             '--target=audio_test_other_input',
             '--properties=node.name=test_individually_muted_rec application.name=test_individually_muted_rec', '-'],
            env=env, stdout=subprocess.DEVNULL, stderr=log)
        cleanup.callback(stop, second_capture)
        until(lambda: linked('test_individually_muted_rec', 'audio_test_other_input'))
        client.wait_state(lambda s: any(n['name'] == 'test_individually_muted_rec'
                                        and n['audio'].get('muted') is False for n in s['nodes']))
        assert client.request('node.level', dict(identity=identity('test_individually_muted_rec'), muted=True))['outcome'] == 'applied'
        client.wait_state(lambda s: node('test_individually_muted_rec')['audio']['muted'] is True)
        assert client.request('audio.mute_all', dict(generation=client.state['generation'], muted=True, scope='inputs'))['outcome'] == 'applied'
        client.wait_state(lambda s: s.get('master', {}).get('recordingMuted') is True
                          and node('audio_test_other_input')['audio']['muted'] is True)
        assert client.request('audio.mute_all', dict(generation=client.state['generation'], muted=False, scope='inputs'))['outcome'] == 'applied'
        client.wait_state(lambda s: s.get('master', {}).get('recordingMuted') is False
                          and node('audio_test_other_input')['audio']['muted'] is False)
        assert node('test_individually_muted_rec')['audio']['muted'] is True, \
            'Master unmute cleared an individual application mute'
        stop(second_capture)
        client.wait_state(lambda s: all(n['name'] != 'test_individually_muted_rec' for n in s['nodes']))
        stop(tone_capture)
        client.wait_state(lambda s: all(n['name'] != 'test_pinned_tone' for n in s['nodes']))
        print('PASS: master mute silences pinned non-default microphones, preserves individual app mutes, and drives confirmed indicators', flush=True)

        # A standby Bluetooth mic has no live controls, but an intentional
        # recording link is what lets WirePlumber activate the headset profile.
        autoswitch = 'bluetooth.autoswitch-to-headset-profile'
        def set_autoswitch(enabled):
            run('pw-metadata', '-n', 'sm-settings', '0', autoswitch, json.dumps(enabled), 'Spa:String:JSON')
            client.wait_state(lambda s: s.get('policies', {}).get(autoswitch) is enabled)

        # Set the initial policy before the device registers and schedules its
        # first profile evaluation.
        set_autoswitch(False)
        # These silent loopbacks keep routing independent of the tone generators
        # used by the preceding mute checks.
        def silent_source(name, properties=''):
            process = launch(['pw-loopback', '--capture-props=node.autoconnect=false',
                              f'--playback-props=node.name={name} media.class=Audio/Source {properties}'])
            client.wait_state(lambda s: any(n['name'] == name and n['state'] for n in s['nodes']))
            return process

        desk = 'audio_test_desk_loopback'
        desk_loopback = silent_source(desk)
        assert select(desk)['outcome'] == 'applied'
        headset_fixture = work/'headset-device'
        flags = shlex.split(run('pkg-config', '--cflags', '--libs', 'libpipewire-0.3'))
        run('cc', str(ROOT/'test/fixtures/routed-device.c'), '-o', str(headset_fixture), *flags)
        headset = launch([str(headset_fixture), str(work/'headset-control'), '--profiles', '--loopback'])
        state = client.wait_state(lambda s: s.get('catalogReady') and any(c['bluetooth'] for c in s['profiles']))
        card = next(c['identity']['id'] for c in state['profiles'] if c['bluetooth'])
        mic = 'audio_test_headset_loopback'
        loopback = silent_source(mic, f'bluez5.loopback=true device.id={card}')
        listener = start_stream('test_headset_call', True)
        until(lambda: linked('test_headset_call', desk))
        standby = identity(mic)
        rejected('route.set', dict(identity=identity('test_headset_call'), target=standby, mode='override'),
                 {'invalid_target', 'unavailable'})
        rejected('node.level', dict(identity=standby, volume=.2), {'unavailable'})
        rejected('default.set', dict(identity=standby), {'invalid_target', 'unavailable'})
        client.request('rules.set_app', dict(app='test_headset_call', direction='recording', target=mic))
        set_autoswitch(True)
        until(lambda: linked('test_headset_call', mic))
        assert str(standby['id']) not in client.state['inputLoopbacks']
        # Report the capture profile on the existing loopback after the link arrives.
        headset.send_signal(signal.SIGUSR2)
        serial = identity('test_headset_call')['serial']
        client.wait_state(lambda s: not s['busy'] and s['routes']['recording'].get(serial)
                          == {'target': standby['serial'], 'mode': 'override'})
        stop(listener)
        client.wait_state(lambda s: all(n['name'] != 'test_headset_call' for n in s['nodes']))
        headset.send_signal(signal.SIGUSR2)
        client.wait_state(lambda s: str(standby['id']) in s['recordingRouteLoopbacks']
                          and str(standby['id']) not in s['inputLoopbacks'])
        manual = start_stream('test_manual_headset', True)
        until(lambda: linked('test_manual_headset', desk))
        pending = client.send('route.set', dict(identity=identity('test_manual_headset'),
                                                 target=standby, mode='override'))
        until(lambda: linked('test_manual_headset', mic))
        headset.send_signal(signal.SIGUSR2)
        assert client.response(pending)['result']['outcome'] == 'applied'
        stop(manual)
        stop(loopback)
        stop(headset)
        stop(desk_loopback)
        print('PASS: manual and saved recording routes can activate a standby headset microphone', flush=True)

        output = 'audio_test_routed_output'
        client.wait_state(lambda s: all(n['name'] != output for n in s['nodes']))
        device = launch([str(headset_fixture), str(work/'output-control')])
        client.wait_state(lambda s: s.get('catalogReady') and s['outputs']['availability'].get(output) is True)
        hardware = identity(output)
        assert select(output)['outcome'] == 'applied'
        player_name = 'test_output_availability'
        player = start_stream(player_name)
        until(lambda: linked(player_name, output))
        device.send_signal(signal.SIGWINCH)
        client.wait_state(lambda s: s.get('catalogReady') and s['outputs']['availability'].get(output) is False)
        assert identity(output) == hardware
        until(lambda: linked(player_name, output))
        for muted in (True, False):
            assert client.request('node.level', dict(identity=hardware, muted=muted))['outcome'] == 'applied'
            client.wait_state(lambda s: s['generation'] == hardware['generation'] and any(
                n['id'] == hardware['id'] and n['serial'] == hardware['serial']
                and n['audio']['muted'] is muted for n in s['nodes']))
        assert select('audio_test_output', hardware)['outcome'] == 'applied'
        until(lambda: linked(player_name, 'audio_test_output'))
        rejected('default.set', dict(identity=hardware), {'invalid_target'})
        rejected('route.set', dict(identity=identity(player_name), target=hardware, mode='override'), {'invalid_target'})
        client.request('rules.set_app', dict(app=player_name, direction='playback', target=output))
        time.sleep(1.2)
        assert linked(player_name, 'audio_test_output'), 'Applied a rule to the disconnected output'
        device.send_signal(signal.SIGWINCH)
        client.wait_state(lambda s: s.get('catalogReady') and s['outputs']['availability'].get(output) is True)
        assert identity(output) == hardware
        until(lambda: linked(player_name, output))
        stop(player)
        stop(device)
        print('PASS: unavailable outputs keep current mute and fallback controls, and saved routes resume when ports return', flush=True)

        # The real policy checks above cover user behavior. A second private
        # graph owns its metadata in PipeWire and keeps fixed links, allowing
        # deterministic partial-write and concurrent-client fault injection.
        stop(follow)
        stop(pinned)
        stop(wp)
        stop(pw)
        client.wait_state(lambda s: not s.get('connected'))
        generation = client.state['generation']
        fixture = (ROOT/'test/fixtures/pipewire.conf').read_text()
        fixture = fixture.replace('audio_test_playback', 'test_follow')
        sink_block = fixture[fixture.index('    { factory = adapter args = {'):fixture.index('    { factory = adapter args = {\n        factory.name = support.null-audio-sink\n        node.name = audio_test_input')]
        stream_block = fixture[fixture.rindex('    { factory = adapter args = {'):fixture.rindex(']')]
        fallback_streams = ['test_master_owned', 'test_individually_muted', 'test_reclaimed_mute']
        config.write_text(fixture.rsplit(']',1)[0]
            + sink_block.replace('audio_test_output','audio_test_other_output')
            + sink_block.replace('audio_test_output','audio_test_third_output')
            + ''.join(stream_block.replace('test_follow', name) for name in fallback_streams) + ']\n')
        pw = launch(['pipewire', '-c', str(config)])
        client.wait_state(lambda s: s.get('graphReady') and s['generation'] != generation)

        # With no downstream sink, master mute must use the stream's own mute control.
        original_stream = identity('test_master_owned')
        client.request('node.level', dict(identity=identity('test_individually_muted'), muted=True))
        assert client.request('audio.mute_all', dict(generation=client.state['generation'], muted=True))['outcome'] == 'applied'
        assert all(node(name)['audio']['muted'] for name in fallback_streams)
        reclaimed = identity('test_reclaimed_mute')
        run('pw-cli', 'set-param', str(reclaimed['id']), 'Props', '{ mute: false }')
        client.wait_state(lambda s: any(n['id'] == reclaimed['id'] and n['audio']['muted'] is False
                                        for n in s['nodes']))
        client.request('node.level', dict(identity=reclaimed, muted=True))

        client.close()
        stop(backend)
        backend = launch([str(BINARY)], dict(env, PATH=str(work/'empty-path')))
        until(path.exists)
        client = Client(path)
        cleanup.callback(client.close)
        client.request('state.subscribe')
        client.wait_state(lambda s: s.get('graphReady'))
        restored_stream = identity('test_master_owned')
        assert restored_stream['generation'] != original_stream['generation']
        assert restored_stream['serial'] == original_stream['serial']
        assert client.request('audio.mute_all', dict(generation=client.state['generation'], muted=False, scope='inputs'))['outcome'] == 'applied'
        assert node('test_master_owned')['audio']['muted'] is True
        assert client.request('audio.mute_all', dict(generation=client.state['generation'], muted=False))['outcome'] == 'applied'
        assert node('test_master_owned')['audio']['muted'] is False
        assert node('test_individually_muted')['audio']['muted'] is True
        assert node('test_reclaimed_mute')['audio']['muted'] is True
        print('PASS: master unmute after backend restart restores only its own stream mutes', flush=True)

        for key in ('default.audio.sink', 'default.configured.audio.sink'):
            run('pw-metadata', '-n', 'default', '0', key, '{"name":"audio_test_other_output"}', 'Spa:String:JSON')
        run('pw-link', 'test_follow:monitor_FL', 'audio_test_other_output:playback_FL')
        until(lambda: linked('test_follow', 'audio_test_other_output'))
        assert route('test_follow', 'audio_test_other_output', 'default')['outcome'] == 'applied'
        stream_id = identity('test_follow')['id']
        other = identity('audio_test_output')
        request = client.send('route.set', dict(identity=identity('test_follow'), target=other, mode='override'))
        key = str(stream_id)+':target.object'
        client.wait_state(lambda s: s['metadata']['default'].get(key,{}).get('value') == other['serial'])
        run('pw-metadata', '-n', 'default', '--', str(stream_id), 'target.node', '-1', 'Spa:Id')
        reply = client.response(request)
        assert reply.get('error',{}).get('code') == 'not_applied', reply
        assert linked('test_follow', 'audio_test_other_output')
        assert client.state['metadata']['default'][key]['value'] == '-1'

        request = client.send('route.set', dict(identity=identity('test_follow'), target=other, mode='override'))
        client.wait_state(lambda s: s['metadata']['default'].get(key,{}).get('value') == other['serial'])
        third = identity('audio_test_third_output')
        run('pw-metadata', '-n', 'default', '--', str(stream_id), 'target.object', third['serial'], 'Spa:Id')
        run('pw-metadata', '-n', 'default', '--', str(stream_id), 'target.node', str(third['id']), 'Spa:Id')
        client.wait_state(lambda s: s['metadata']['default'].get(key,{}).get('value') == third['serial']
            and s['metadata']['default'].get(str(stream_id)+':target.node',{}).get('value') == str(third['id']))
        reply = client.response(request)
        assert reply.get('error',{}).get('outcome') == 'unknown', reply
        assert client.state['metadata']['default'][key]['value'] == third['serial']
        assert linked('test_follow', 'audio_test_other_output')
        assert route('test_follow', 'audio_test_other_output', 'default')['outcome'] == 'applied'
        print('PASS: partial routing rolls back; a third-party target is preserved and reports an unknown outcome', flush=True)

        # Deny the backend metadata writes without changing the private graph.
        objects = json.loads(run('pw-dump'))
        backend_id = next(o['id'] for o in objects if o['type'] == 'PipeWire:Interface:Client'
            and o.get('info',{}).get('props',{}).get('application.id') == 'ssupt.audio-control')
        metadata_id = next(o['id'] for o in objects if o['type'] == 'PipeWire:Interface:Metadata' and o.get('props',{}).get('metadata.name') == 'default')
        run('pw-cli', 'permissions', str(backend_id), str(metadata_id), '0500')
        rejected('route.set', dict(identity=identity('test_follow'), target=identity('audio_test_output'), mode='override'), {'not_applied'})
        assert linked('test_follow', 'audio_test_other_output')
        rejected('default.set', dict(identity=identity('audio_test_output')), {'not_applied'})
        assert default('playback') == 'audio_test_other_output'
        print('PASS: rejected metadata writes do not report success and preserve the previous route/default', flush=True)
        run('pw-cli', 'permissions', str(backend_id), str(metadata_id), '0777')
        request = client.send('default.set', dict(identity=identity('audio_test_output')))
        client.wait_state(lambda s: json.loads(s['metadata']['default']['0:default.configured.audio.sink']['value'])['name'] == 'audio_test_output')
        run('pw-metadata', '-n', 'default', '0', 'default.configured.audio.sink', '{"name":"audio_test_third_output"}', 'Spa:String:JSON')
        client.wait_state(lambda s: json.loads(s['metadata']['default']['0:default.configured.audio.sink']['value'])['name'] == 'audio_test_third_output')
        reply = client.response(request)
        assert reply.get('error',{}).get('outcome') == 'unknown', reply
        assert json.loads(client.state['metadata']['default']['0:default.configured.audio.sink']['value'])['name'] == 'audio_test_third_output'
        run('pw-metadata', '-n', 'default', '0', 'default.audio.sink', '{"name":"audio_test_third_output"}', 'Spa:String:JSON')
        run('pw-link', '-d', 'test_follow:monitor_FL', 'audio_test_other_output:playback_FL')
        run('pw-link', 'test_follow:monitor_FL', 'audio_test_third_output:playback_FL')
        until(lambda: default('playback') == 'audio_test_third_output')
        until(lambda: linked('test_follow', 'audio_test_third_output'))
        print('PASS: a concurrent default selection is not overwritten by rollback', flush=True)

        other = identity('audio_test_output')
        request = client.send('route.set', dict(identity=identity('test_follow'), target=other, mode='override'))
        client.wait_state(lambda s: s['metadata']['default'].get(key,{}).get('value') == other['serial'])
        stop(pw)
        reply = client.response(request)
        assert reply.get('error',{}).get('outcome') == 'unknown', reply
        print('PASS: server loss during an admitted route reports an unknown outcome', flush=True)
    except Exception:
        log.flush()
        log.seek(0)
        print(log.read()[-16000:], file=sys.stderr)
        if client is not None: print(json.dumps(dict(routes=client.state.get('routes'), metadata=client.state.get('metadata',{}).get('default'), replies=client.replies)), file=sys.stderr)
        raise
