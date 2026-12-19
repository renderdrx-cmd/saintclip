import gzip, hashlib, subprocess
data = gzip.decompress(open('audio_patch_00.txt', 'rb').read() + open('audio_patch_01.txt', 'rb').read())
open('/tmp/change.patch', 'wb').write(data)
subprocess.run(['git', 'apply', '--whitespace=nowarn', '/tmp/change.patch'], check=True)
blob = open('src/audio.rs', 'rb').read()
sha = hashlib.sha1(b'blob %d\0' % len(blob) + blob).hexdigest()
assert sha == '3fc3217df65ab296388f7f09f5a964b6da54bd13', sha
print('audio blob matches')
