import base64, gzip, os, re, subprocess, traceback
if os.path.exists('apply_log.txt'):
    raise SystemExit(0)
def commit_push():
    subprocess.run(['git', '-c', 'user.name=renderdrx-cmd', '-c', 'user.email=renderdrx@gmail.com', 'commit', '-m', 'apply ui polish result'], check=True)
    subprocess.run(['git', 'push', 'origin', 'HEAD:fix/ui-polish'], check=True)
try:
    raw = b''
    for i in range(18):
        p = 'chunks/c%02d' % i
        b = open(p, 'rb').read()
        if all(c in b'\r\n\t' or 32 <= c < 127 for c in b):
            b = base64.b64decode(re.sub(rb'\s+', b'', b))
        raw += b
    data = gzip.decompress(raw)
    subprocess.run(['git', 'apply', '--whitespace=nowarn', '-'], input=data, check=True)
    files = ['src/engine.rs', 'src/toast.rs', 'src/ui/draw.rs', 'src/ui/layout.rs', 'src/ui/mod.rs']
    for f in files:
        subprocess.run(['git', 'add', f], check=True)
    commit_push()
except Exception:
    open('apply_log.txt', 'w').write(traceback.format_exc())
    subprocess.run(['git', 'add', 'apply_log.txt'], check=True)
    commit_push()
