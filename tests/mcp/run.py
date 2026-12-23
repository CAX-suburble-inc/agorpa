#!/usr/bin/env python3 -I
"""End to end: the real agorpad on a private bus, the real agorpa-mcp over stdio, and the
four tools asked for. Silent: no window, no sound. Usage: tests/mcp/run.py <agorpad> <agorpa-mcp>
Run it inside `dbus-run-session -- ` so the bus is private."""
import json, os, subprocess, sys, tempfile, time

agorpad, mcp = sys.argv[1], sys.argv[2]
data = tempfile.mkdtemp(prefix='agorpa-mcp-')
env = dict(os.environ, XDG_DATA_HOME=data)
service = subprocess.Popen([agorpad, '--service'], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
failures = []


def check(what, ok, detail=''):
    print(('PASS ' if ok else 'FAIL ') + what + (f'  [{detail}]' if detail else ''), flush=True)
    if not ok:
        failures.append(what)


try:
    server = subprocess.Popen([mcp], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def rpc(method, params=None, ident=[0]):
        ident[0] += 1
        server.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': ident[0], 'method': method, 'params': params or {}}) + '\n')
        server.stdin.flush()
        return json.loads(server.stdout.readline())

    hello = rpc('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {}, 'clientInfo': {'name': 'test', 'version': '0'}})
    check('it introduces itself', hello['result']['serverInfo']['name'] == 'agorpa-mcp')
    names = sorted(t['name'] for t in rpc('tools/list')['result']['tools'])
    check('it offers four read-only tools', names == ['agorpa_activity', 'agorpa_rules', 'agorpa_status', 'agorpa_top_memory'], str(names))

    # The service needs a moment to finish its first scan.
    status = None
    for _ in range(40):
        status = rpc('tools/call', {'name': 'agorpa_status', 'arguments': {}})['result']
        if not status['isError']:
            break
        time.sleep(1)
    check('status answers from the real service', not status['isError'] and status['structuredContent']['memory_total_mb'] > 0, json.dumps(status.get('structuredContent'))[:120])
    check('acting is off in a fresh profile', status['structuredContent']['acting'] is False)
    top = rpc('tools/call', {'name': 'agorpa_top_memory', 'arguments': {'limit': 3}})['result']
    check('top memory lists programs', not top['isError'] and len(top['structuredContent']['programs']) <= 3, json.dumps(top['structuredContent'])[:120])
    activity = rpc('tools/call', {'name': 'agorpa_activity', 'arguments': {}})['result']
    check('activity answers (empty in a fresh profile)', activity['structuredContent'] == {'events': []}, str(activity['structuredContent']))
    rules = rpc('tools/call', {'name': 'agorpa_rules', 'arguments': {}})['result']['structuredContent']
    check('rules count shipped websites without naming them', rules['websites_with_rules'] >= 0 and 'site' not in json.dumps(rules['rules']))
    check('and it never says a web address', 'http' not in json.dumps(rules))
    server.stdin.close()
    server.wait(timeout=10)
    check('it ends when the assistant hangs up', server.returncode == 0, str(server.returncode))
finally:
    service.terminate()
    service.wait(timeout=20)
print(f"{len(failures)} failed")
sys.exit(1 if failures else 0)
