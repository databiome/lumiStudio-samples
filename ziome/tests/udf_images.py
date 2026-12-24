"""UDF images for the tests: those of Windows (IMAPI, what Explorer burns with) and small ones made by hand with what
IMAPI never writes."""
import struct, subprocess
from pathlib import Path

IMAPI = r'''
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System; using System.IO; using System.Runtime.InteropServices; using System.Runtime.InteropServices.ComTypes;
public static class ImageFile {
  public static void Save(object source, string path) {
    var stream = (IStream)source; System.Runtime.InteropServices.ComTypes.STATSTG info; stream.Stat(out info, 1);
    var buffer = new byte[1 << 20]; var count = Marshal.AllocHGlobal(4);
    using (var file = File.Create(path)) { long left = info.cbSize;
      while (left > 0) { stream.Read(buffer, buffer.Length, count); int n = Marshal.ReadInt32(count);
        if (n <= 0) break; file.Write(buffer, 0, n); left -= n; } }
    Marshal.FreeHGlobal(count); } }
'@
foreach ($kind in $args[2].Split(',')) {
  $name, $systems, $revision = $kind.Split(':')
  $image = New-Object -ComObject IMAPI2FS.MsftFileSystemImage
  $image.ChooseImageDefaultsForMediaType(12)
  $image.FreeMediaBlocks = 0
  $image.FileSystemsToCreate = [int]$systems
  if ([int]$systems -band 4) { $image.UDFRevision = [Convert]::ToInt32($revision, 16) }
  $image.VolumeName = 'TEST'
  $image.Root.AddTree($args[0], $false)
  [ImageFile]::Save($image.CreateResultImage().ImageStream, (Join-Path $args[1] ($name + '.iso')))
}
'''


def imapi(source, target, *kinds):
    """kinds: name:systems:revision; systems 1 ISO 9660, 2 Joliet, 4 UDF"""
    script = Path(target) / 'imapi.ps1'
    script.write_text(IMAPI, encoding='utf-8-sig')
    r = subprocess.run(['powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', str(script), str(source),
                        str(target), ','.join(kinds)], capture_output=True, timeout=60)
    assert r.returncode == 0, r.stderr.decode('cp949', 'replace')


S = 2048
PART = 300


def tag(ident, body, at=0):
    head = bytearray(struct.pack('<HHBBHHHI', ident, 2, 0, 0, 0, 0, 0, at))
    head[4] = sum(head) & 0xFF
    return bytes(head) + body


def short(size, block, kind=0):
    return struct.pack('<II', size | kind << 30, block)


def long(size, block, part=0, kind=0):
    return struct.pack('<IIH6x', size | kind << 30, block, part)


def entry(kind, size, lists, style=0):
    """a file entry; style 3: lists is the data itself"""
    stamp = struct.pack('<HhBBBBBBBB', 1 << 12 | 540, 2026, 3, 1, 9, 30, 0, 0, 0, 0)
    icb = struct.pack('<IHHHBBIHH', 0, 4, 0, 1, 0, kind, 0, 0, style)
    body = icb + struct.pack('<IIIHBBIQQ', 0, 0, 0, 1, 0, 0, 0, size, 0) + stamp * 3 + bytes(4 + 16 + 32 + 8)
    return tag(261, body + struct.pack('<II', 0, len(lists)) + lists)


def named(name, block, flags=0, wide=False):
    raw = b'' if name is None else b'\x10' + name.encode('utf-16-be') if wide else b'\x08' + name.encode('latin-1')
    body = struct.pack('<HBB', 1, flags, len(raw)) + long(S, block) + struct.pack('<H', 0) + raw
    return tag(257, body + bytes(-(16 + len(body)) % 4))


def by_hand(path, spared=False):
    """what is in it; the blocks of the partition are given by number"""
    blocks = {}
    blocks[0] = tag(256, bytes(400 - 16) + long(S, 1))
    listing = (named(None, 1, 8 | 2) + named('gone.txt', 99, 4) + named('embedded.txt', 3) + named('한글 이름.txt', 4, wide=True)
               + named('a/b\\c', 5) + named('loop', 1, 2) + named('sub', 10, 2) + named('moved.txt', 13)
               + named('empty', 16) + named('link', 17) + named('broken', 60))
    blocks[1] = entry(4, len(listing), short(len(listing), 2))
    blocks[2] = listing
    blocks[3] = entry(5, 5, b'hello', 3)
    # recorded, never written, and the rest of the list elsewhere
    blocks[4] = entry(5, 3 * S + 10, short(S, 6) + short(S, 0, 2) + short(S, 7, 3))
    blocks[6] = b'A' * S
    blocks[7] = tag(258, struct.pack('<II', 0, 16) + short(S, 8) + short(10, 9))
    blocks[8] = b'B' * S
    blocks[9] = b'C' * 10
    blocks[5] = entry(5, 3, long(3, 12), 1)
    blocks[12] = b'xyz'
    below = named(None, 1, 8 | 2) + named('deep.bin', 14)
    blocks[10] = entry(4, len(below), short(len(below), 11))
    blocks[11] = below
    blocks[13] = tag(248, bytes(20) + long(S, 15))
    blocks[15] = entry(5, 5, b'moved', 3)
    blocks[14] = entry(5, 4, b'deep', 3)
    blocks[16] = entry(5, 0, b'')
    blocks[17] = entry(12, 3, b'abc', 3)

    sectors = {16: b'\0BEA01\x01', 17: b'\0NSR02\x01', 18: b'\0TEA01\x01'}
    sectors[256] = tag(2, struct.pack('<IIII', 16 * S, 32, 16 * S, 32))
    sectors[32] = tag(5, struct.pack('<IHH', 1, 1, 0) + bytes(188 - 24) + struct.pack('<II', PART, 100))
    maps = struct.pack('<BBHH', 1, 6, 1, 0)
    if spared:
        maps = struct.pack('<BBHB23s8xHH', 2, 64, 0, 0, b'*UDF Sparable Partition', 1, 0) + bytes(24)
    volume = struct.pack('<I', 1) + bytes(212 - 20) + struct.pack('<IB23sH6x', S, 0, b'*OSTA UDF Compliant', 0x102)
    volume += long(S, 0) + struct.pack('<II', len(maps), 1) + bytes(440 - 272) + maps
    sectors[33] = tag(6, volume)
    sectors[34] = tag(8, b'')
    sectors |= {PART + n: data for n, data in blocks.items()}
    image = bytearray((PART + 100) * S)
    for n, data in sectors.items():
        assert len(data) <= S
        image[n * S:n * S + len(data)] = data
    Path(path).write_bytes(image)
    return {'embedded.txt': b'hello', '한글 이름.txt': b'A' * S + bytes(S) + b'B' * S + b'C' * 10, 'a_b_c': b'xyz',
            'moved.txt': b'moved', 'empty': b'', 'sub/deep.bin': b'deep'}
