import base64, gzip, os, re, subprocess, traceback
BASE = '93aa86fb94090e738b9e9a20343b573b015e71f5'
def commit_push():
    subprocess.run(['git', '-c', 'user.name=renderdrx-cmd', '-c', 'user.email=renderdrx@gmail.com', 'commit', '-m', 'apply volume bar patch'], check=True)
    subprocess.run(['git', 'push', '--force', 'origin', 'HEAD:fix/volume-apply'], check=True)
try:
    raw = b''
    for i in range(11):
        p = 'chunks/v%02d' % i
        b = open(p, 'rb').read()
        if all(c in b'\r\n\t' or 32 <= c < 127 for c in b):
            b = base64.b64decode(re.sub(rb'\s+', b'', b))
        raw += b
    data = gzip.decompress(raw)
    subprocess.run(['git', 'fetch', 'origin', 'main'], check=True)
    subprocess.run(['git', 'checkout', '-q', '-B', 'volume-slider', BASE], check=True)
    subprocess.run(['git', 'apply', '--whitespace=nowarn', '-'], input=data, check=True)
    subprocess.run(['git', 'add', 'src'], check=True)
    subprocess.run(['git', '-c', 'user.name=renderdrx-cmd', '-c', 'user.email=renderdrx@gmail.com', 'commit', '-m', 'Add a volume bar to the clip player'], check=True)
    subprocess.run(['git', 'push', '--force', 'origin', 'volume-slider:volume-slider'], check=True)
except Exception:
    open('apply_log.txt', 'w').write(traceback.format_exc())
    subprocess.run(['git', 'add', 'apply_log.txt'], check=True)
    commit_push()
