import base64, gzip, hashlib, subprocess
b64 = open('hk_patch_00.txt').read().strip() + open('hk_patch_01.txt').read().strip()
data = gzip.decompress(base64.b64decode(b64))
open('/tmp/change.patch', 'wb').write(data)
subprocess.run(['git', 'apply', '--whitespace=nowarn', '/tmp/change.patch'], check=True)
expected = {
    'src/config.rs': 'fa85b0032c0622e38f07bcbf00d5cc9a24c566f7',
    'src/ui/draw.rs': 'b0069223b7b7e160482d47d1b5bf49fa9e6793f0',
    'src/ui/layout.rs': '32c41688795785759857460ffe54f2cc79b3e684',
    'src/ui/mod.rs': '158d91869a0a649490804e406a0be5b5edf28a07',
}
for p, want in expected.items():
    blob = open(p, 'rb').read()
    sha = hashlib.sha1(b'blob %d\0' % len(blob) + blob).hexdigest()
    assert sha == want, (p, sha)
print('all blobs match')
