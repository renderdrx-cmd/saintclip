import base64, gzip, os, re, subprocess
raw = b''
for i in range(18):
    p = f'chunks/c{i:02d}'
    b = open(p, 'rb').read()
    if all(c in b'\r\n\t' or 32 <= c < 127 for c in b):
        b = base64.b64decode(re.sub(rb'\s+', b'', b))
    raw += b
data = gzip.decompress(raw)
subprocess.run(['git', 'apply', '--whitespace=nowarn', '-'], input=data, check=True)
files = ['src/engine.rs', 'src/toast.rs', 'src/ui/draw.rs', 'src/ui/layout.rs', 'src/ui/mod.rs']
for f in files:
    subprocess.run(['git', 'add', f], check=True)
subprocess.run(['git', '-c', 'user.name=renderdrx-cmd', '-c', 'user.email=renderdrx@gmail.com', 'commit', '-m', 'Polish the UI: quieter monochrome design system, cleaner settings and status, subtle fades'], check=True)
subprocess.run(['git', 'push', 'origin', 'HEAD:fix/ui-polish'], check=True)
