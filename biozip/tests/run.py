"""The engine against other programs: Python's zipfile and tarfile, 7-Zip, and Bandizip's bz.exe when it is installed.
From lumiZip's tests/run.py (MIT, Copyright (c) 2026 Youngje Ahn), with paths and tools for other systems than Windows.

    cargo build --release -p biozip-cli      (first)
    python -I tests/run.py [--big] [name ...]

Work files go to out/test. --big adds a file over 4 GB (ZIP64; needs 10 GB of disk)."""
import bz2, concurrent.futures, hashlib, io, json, os, random, re, shutil, struct, subprocess, sys, tarfile, zipfile, zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXE = Path(os.environ.get('ENGINETEST') or ROOT / 'target' / 'release' / ('enginetest.exe' if os.name == 'nt' else 'enginetest'))
WORK = ROOT / 'out' / 'test'
SEVEN = Path(r'C:\Program Files\7-Zip\7z.exe') if os.name == 'nt' else Path(shutil.which('7z') or '/none')
BZ = Path(r'C:\Program Files\Bandizip\bz.exe')
SEVEN_VERSION = int((re.search(rb'7-Zip\D*(?:\[64\] )?(\d+)\.', subprocess.run([str(SEVEN)], capture_output=True).stdout) or [0, 0])[1]) if SEVEN.exists() else 0
SEVEN_OLD = SEVEN_VERSION < 24
if SEVEN_VERSION < 21:  # the old p7zip reads passwords in other letters
    SEVEN = Path('/none')
sys.stdout.reconfigure(encoding='utf-8')
TESTS = []


def test(fn):
    TESTS.append(fn)
    return fn


def run(*args, ok=0):
    r = subprocess.run([str(EXE), *map(str, args)], capture_output=True, timeout=300)
    out = r.stdout.decode('utf-8', 'replace')
    assert r.returncode in (ok if isinstance(ok, tuple) else (ok,)), f'exit {r.returncode}, expected {ok}: {args}\n{out[-1500:]}{r.stderr.decode("utf-8", "replace")[-1500:]}'
    return out


def bz(*args, ok=True):
    if not BZ.exists():
        return
    r = subprocess.run([str(BZ), *map(str, args)], capture_output=True, timeout=300, stdin=subprocess.DEVNULL)
    assert (r.returncode == 0) == ok, f'bz {args}: {r.returncode}\n' + r.stdout.decode('utf-8', 'replace')[-1000:]


def seven(*args):
    """7-Zip knows Zstandard in ZIPs from version 24 on"""
    if SEVEN.exists() and not (SEVEN_OLD and any('zst' in str(a) for a in args)):
        r = subprocess.run([str(SEVEN), *map(str, args)], capture_output=True, timeout=300, stdin=subprocess.DEVNULL)
        assert r.returncode == 0, f'7z {args}: {r.returncode}\n' + r.stdout.decode('utf-8', 'replace')[-1000:]


def tree(folder):
    """a folder with what goes wrong: empty files and folders, Korean and long names, data that does and does not pack"""
    rnd = random.Random(7)
    files = {
        '빈 파일.txt': b'',
        '문서/읽어보기.txt': '안녕하세요 lumiZip\r\n'.encode() * 4000,
        '문서/깊은/폴더/한글 이름 (1).csv': b'a,b,c\n' * 50000,
        'data/random.bin': rnd.randbytes(3_300_000),
        'data/mixed.bin': b''.join(rnd.randbytes(1000) + b'\0' * 5000 for _ in range(900)),
        'data/exact.bin': b'0123456789abcdef' * 65536 * 2,
        'data/one.bin': b'x',
        'photo.jpg': rnd.randbytes(200_000),
        ('긴' * 60 + '/') * 3 + 'long.txt': b'long path',
    }
    for name, data in files.items():
        p = lp(folder / name)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, 'wb') as f:
            f.write(data)
        os.utime(p, (1700000000, 1700000000))
    os.makedirs(folder / '빈 폴더', exist_ok=True)
    return files


def lp(p):
    return ('\\\\?\\' if os.name == 'nt' else '') + os.path.abspath(p)


def snapshot(folder):
    found = {}
    base = lp(folder)
    for at, dirs, names in os.walk(base):
        for n in names:
            p = os.path.join(at, n)
            found[os.path.relpath(p, base).replace('\\', '/')] = hashlib.sha256(open(p, 'rb').read()).hexdigest()
        for d in dirs:
            found[os.path.relpath(os.path.join(at, d), base).replace('\\', '/') + '/'] = 'folder'
    return found


def fresh(name):
    d = WORK / name
    if d.exists():
        shutil.rmtree(lp(d))
    d.mkdir(parents=True)
    return d


def round_trip(d, archive, *options, bandizip=(), dates=True):
    src = d / 'src'
    if not src.exists():
        tree(src)
    run('create', d / archive, src, '--root=0', *options)
    main = d / archive if (d / archive).exists() else d / (archive + '.001')
    pw = [o for o in options if o.startswith('--password')]
    run('test', main, *pw)
    run('extract', main, d / 'out', *pw)
    assert snapshot(src) == snapshot(d / 'out'), 'contents differ'
    if dates:
        assert int(os.path.getmtime(d / 'out/photo.jpg')) == 1700000000, 'dates differ'
    if bandizip is not None:
        bz('t', *bandizip, main)
        # on Windows 7-Zip knows only passwords the system's code page has
        strange = os.name == 'nt' and __import__('locale').getencoding() != 'cp949' and not ''.join(bandizip).isascii()
        if main.suffix == '.zip' and not strange and not (SEVEN_OLD and '--zstd=1' in options):
            seven('t', *[p.replace('-p:', '-p') for p in bandizip], main)
    return main


@test
def zip_plain(d):
    main = round_trip(d, 'a.zip', '--comment=설명 comment')
    with zipfile.ZipFile(main) as z:
        assert z.testzip() is None
        assert z.comment.decode() == '설명 comment'
        assert '문서/읽어보기.txt' in z.namelist() and '빈 폴더/' in z.namelist()


@test
def zip_levels(d):
    sizes = []
    for level in (0, 1, 5, 9):
        run('create', d / f'{level}.zip', tree_once(d), '--root=0', f'--level={level}')
        with zipfile.ZipFile(d / f'{level}.zip') as z:
            assert z.testzip() is None
        sizes.append((d / f'{level}.zip').stat().st_size)
    assert sizes[0] > sizes[1] >= sizes[2] >= sizes[3], sizes


def tree_once(d):
    if not (d / 'src').exists():
        tree(d / 'src')
    return d / 'src'


def large(d):
    """files that are cut into segments: packed, stored, ending on a segment's border"""
    src = d / 'src'
    src.mkdir()
    rnd = random.Random(3)
    some = b''.join(rnd.randbytes(700) + b'segment ' * 400 for _ in range(6000))
    (src / 'odd.bin').write_bytes(some[:22_222_222])
    (src / 'even.bin').write_bytes(some[:4 << 20] * 3)
    (src / 'movie.mp4').write_bytes(rnd.randbytes(13_000_000))
    (src / 'small.txt').write_bytes(b'small')
    (src / 'empty.txt').write_bytes(b'')
    os.utime(src / 'odd.bin', (1700000000, 1700000000))
    return src


@test
def zip_segments(d):
    large(d)
    for name, options in (('deflate', []), ('zstd', ['--zstd=1']), ('split', ['--zstd=1', '--volume=3000000'])):
        main = round_trip(d, name + '.zip', *options, dates=False)
        shutil.rmtree(lp(d / 'out'))
    data = bytearray((d / 'deflate.zip').read_bytes())
    with zipfile.ZipFile(d / 'deflate.zip') as z:
        assert z.testzip() is None
        info = z.getinfo('odd.bin')
        assert b'ZL' in info.extra or b'ZL'[::-1] in info.extra
    # a table that lies: too short, wrong sizes, damaged data under a right table
    at = data.index(b'\x5a\x4c', data.rindex(b'PK\1\2' + data[:0]) - 2000)
    lying = bytearray(data)
    lying[at + 9] ^= 0x55
    (d / 'lying.zip').write_bytes(lying)
    run('test', d / 'lying.zip')  # read from the start then
    data[info.header_offset + 3_000_000] ^= 0xFF
    (d / 'bad.zip').write_bytes(data)
    assert 'odd.bin' in run('test', d / 'bad.zip', ok=1)
    # the table stays right in a changed archive
    run('modify', d / 'zstd.zip', '--rename=odd.bin', '--to=다른/이름.bin')
    run('test', d / 'zstd.zip')
    seven('t', d / 'zstd.zip')


@test
def zip_zstd(d):
    main = round_trip(d, 'a.zip', '--zstd=1')
    with zipfile.ZipFile(main) as z:
        assert z.getinfo('문서/읽어보기.txt').compress_type == 93
        for info in z.infolist() if hasattr(zipfile, 'ZIP_ZSTANDARD') else ():  # Python stops at the first of several frames: a file over 4 MB
            if info.file_size <= 4 << 20:
                z.read(info)
    round_trip(fresh('zip_zstd_aes'), 'a.zip', '--zstd=1', '--password=pw', bandizip=['-p:pw'])
    if not hasattr(zipfile, 'ZIP_ZSTANDARD'):
        return
    x = fresh('zip_zstd_theirs')
    with zipfile.ZipFile(x / 'py.zip', 'w', 93) as z:
        z.writestr('big.txt', b'python zstd ' * 2_000_000)
    run('test', x / 'py.zip')


@test
def zip_without_library(d):
    """a self-extracting program travels without lumiarc.dll"""
    src = large(d)
    alone = d / 'alone'
    alone.mkdir()
    shutil.copy(EXE, alone)
    def one(*a, ok=0):
        r = subprocess.run([str(alone / EXE.name), *map(str, a)], capture_output=True, timeout=300)
        assert r.returncode == ok, r.stdout.decode('utf-8', 'replace')
    run('create', d / 'a.zip', src, '--root=0')
    one('extract', d / 'a.zip', d / 'out')
    assert snapshot(src) == snapshot(d / 'out')
    one('create', d / 'b.zip', src, '--root=0')
    run('test', d / 'b.zip')


@test
def zip_aes(d):
    main = round_trip(d, 'a.zip', '--password=비밀 pass', bandizip=['-p:비밀 pass'])
    assert 'AES-256' in run('list', main)
    run('test', main, '--password=wrong', ok=2)
    round_trip(fresh('zip_aes_unicode'), 'a.zip', '--password=пароль 😀', bandizip=None)
    run('test', main, ok=2)
    data = bytearray(main.read_bytes())
    with zipfile.ZipFile(main) as z:
        info = z.getinfo('data/random.bin')
    data[info.header_offset + 1_000_000] ^= 1
    (d / 'bad.zip').write_bytes(data)
    assert 'data/random.bin' in run('test', d / 'bad.zip', '--password=비밀 pass', ok=1)


@test
def zip_split(d):
    main = round_trip(d, 'a.zip', '--volume=1000000')
    parts = sorted(p.name for p in d.glob('a.z*'))
    assert parts[0] == 'a.z01' and parts[-1] == 'a.zip' and len(parts) >= 4, parts
    assert all((d / p).stat().st_size <= 1000000 for p in parts)
    run('test', d / 'a.z02')


@test
def zip_split_aes(d):
    round_trip(d, 'a.zip', '--volume=700000', '--password=pw', bandizip=['-p:pw'])


@test
def zip_legacy_names(d):
    run('create', d / 'a.zip', tree_once(d), '--root=0', '--utf8=0')
    with zipfile.ZipFile(d / 'a.zip', metadata_encoding='cp949') as z:
        assert '문서/읽어보기.txt' in z.namelist()
    assert '문서/읽어보기.txt|' in run('list', d / 'a.zip')
    run('extract', d / 'a.zip', d / 'out')
    assert snapshot(d / 'src') == snapshot(d / 'out')
    # another page than found out: shift-jis text in a CP949 world
    with zipfile.ZipFile(d / 'j.zip', 'w') as z:
        z.writestr(zipfile.ZipInfo('日本語.txt'.encode('cp932').decode('cp437')), b'x')
    raw = bytearray((d / 'j.zip').read_bytes())
    raw = raw.replace('日本語.txt'.encode('cp932').decode('cp437').encode('utf-8'), b'@@')  # what zipfile stored
    if b'@@' in raw:
        (d / 'j.zip').write_bytes(raw_zip([('日本語.txt'.encode('cp932'), b'x')]))
    assert '日本語.txt|' in run('list', d / 'j.zip', '--page=932')


def zipcrypto(data, password, check):
    keys = [0x12345678, 0x23456789, 0x34567890]
    table = [0] * 256
    for i in range(256):
        c = i
        for _ in range(8):
            c = (c >> 1) ^ 0xEDB88320 if c & 1 else c >> 1
        table[i] = c

    def update(b):
        keys[0] = table[(keys[0] ^ b) & 255] ^ (keys[0] >> 8)
        keys[1] = ((keys[1] + (keys[0] & 255)) * 134775813 + 1) & 0xFFFFFFFF
        keys[2] = table[(keys[2] ^ (keys[1] >> 24)) & 255] ^ (keys[2] >> 8)

    for b in password:
        update(b)
    out = bytearray()
    for b in bytes(11) + bytes([check]) + data:
        t = (keys[2] | 2) & 0xFFFF
        out.append(b ^ (((t * (t ^ 1)) >> 8) & 255))
        update(b)
    return bytes(out)


def raw_zip(entries, flags=0, password=None):
    """a ZIP written by hand: names as bytes, stored, old-style encryption"""
    body, directory = b'', b''
    for name, data in entries:
        crc, packed, flag = zlib.crc32(data), data, flags
        if password:
            packed, flag = zipcrypto(data, password, crc >> 24), flags | 1
        fields = struct.pack('<HHHIIIIHH', 20, flag, 0, 0x5A21_6000, crc, len(packed), len(data), len(name), 0)
        directory += struct.pack('<IH', 0x02014B50, 20) + fields + struct.pack('<HHHII', 0, 0, 0, 0, len(body)) + name
        body += struct.pack('<I', 0x04034B50) + fields + name + packed
    return body + directory + struct.pack('<IHHHHIIH', 0x06054B50, 0, 0, len(entries), len(entries), len(directory),
                                          len(body), 0)


@test
def zip_crypto(d):
    (d / 'c.zip').write_bytes(raw_zip([(b'a.txt', b'secret' * 500), (b'b.txt', b'other' * 300)], password=b'pw'))
    with zipfile.ZipFile(d / 'c.zip') as z:
        assert z.read('a.txt', pwd=b'pw') == b'secret' * 500  # the maker is right
    run('extract', d / 'c.zip', d / 'out', '--password=pw')
    assert (d / 'out/a.txt').read_bytes() == b'secret' * 500
    for wrong in range(40):  # some pass the check byte by chance
        run('test', d / 'c.zip', f'--password=x{wrong}', ok=2)
    # copied as it is by a change of something else
    run('modify', d / 'c.zip', '--rename=a.txt', '--to=폴더/새 이름.txt')
    with zipfile.ZipFile(d / 'c.zip') as z:
        assert z.read('폴더/새 이름.txt', pwd=b'pw') == b'secret' * 500


@test
def zip_paths_stay_inside(d):
    (d / 'evil.zip').write_bytes(raw_zip([(b'../../evil.txt', b'1'), (b'C:/evil2.txt', b'2'), (b'/evil3.txt', b'3'),
                                          (b'a/../../b.txt', b'4'), (b'con.txt', b'5'), (b'x:stream.txt', b'6')]))
    run('extract', d / 'evil.zip', d / 'in' / 'out')
    assert not (d / 'evil.txt').exists() and not (d / 'in/evil.txt').exists()
    names = set(snapshot(d / 'in/out'))
    assert {'evil.txt', 'C_/evil2.txt', 'evil3.txt', 'a/b.txt', '_con.txt', 'x_stream.txt'} <= names, names


@test
def zip_modify(d):
    run('create', d / 'a.zip', tree_once(d), '--root=0', '--comment=old')
    (d / 'new.txt').write_text('new')
    (d / 'photo.jpg').write_bytes(b'replaced')
    run('modify', d / 'a.zip', d / 'new.txt', '--delete=문서', '--rename=data/one.bin', '--to=data/하나.bin', '--comment=새 설명')
    run('modify', d / 'a.zip', d / 'photo.jpg')
    run('modify', d / 'a.zip', d / 'new.txt', '--into=넣은 곳')
    with zipfile.ZipFile(d / 'a.zip') as z:
        names = z.namelist()
        assert z.testzip() is None and z.comment.decode() == '새 설명'
        assert not [n for n in names if n.startswith('문서')]
        assert 'data/하나.bin' in names and 'data/one.bin' not in names and '넣은 곳/new.txt' in names
        assert z.read('photo.jpg') == b'replaced' and names.count('photo.jpg') == 1
    bz('t', d / 'a.zip')


@test
def zip_repair(d):
    run('create', d / 'a.zip', tree_once(d), '--root=0')
    whole = (d / 'a.zip').read_bytes()
    with zipfile.ZipFile(d / 'a.zip') as z:
        broken, count = z.getinfo('data/mixed.bin'), len(z.namelist())
    damaged = bytearray(whole[:whole.rindex(b'PK\1\2')])  # no end record
    damaged[broken.header_offset + 500:broken.header_offset + 600] = bytes(100)
    (d / 'bad.zip').write_bytes(damaged)
    run('list', d / 'bad.zip', ok=2)
    out = run('repair', d / 'bad.zip', d / 'fixed.zip', ok=1)
    assert f'saved {count - 1}' in out and 'data/mixed.bin' in out, out
    with zipfile.ZipFile(d / 'fixed.zip') as z:
        assert z.testzip() is None and '문서/읽어보기.txt' in z.namelist()


@test
def zip_other_methods(d):
    with zipfile.ZipFile(d / 'l.zip', 'w', zipfile.ZIP_LZMA) as z:
        z.writestr('문서/lzma.txt', b'lzma ' * 10000)
        z.writestr('deflate.txt', b'deflate ' * 10000, zipfile.ZIP_DEFLATED)
    run('extract', d / 'l.zip', d / 'out')
    assert (d / 'out/문서/lzma.txt').read_bytes() == b'lzma ' * 10000
    assert (d / 'out/deflate.txt').read_bytes() == b'deflate ' * 10000


@test
def zip_streamed(d):
    """written without seeking: sizes come after the data"""
    class Pipe(io.RawIOBase):
        def __init__(self): self.data = bytearray()
        def writable(self): return True
        def write(self, b): self.data += b; return len(b)
    pipe = Pipe()
    with zipfile.ZipFile(pipe, 'w', zipfile.ZIP_DEFLATED) as z:
        z.writestr('a.txt', b'aaaa' * 9999)
        z.writestr('b.txt', b'bbbb' * 9999)
    (d / 's.zip').write_bytes(pipe.data)
    run('test', d / 's.zip')
    (d / 'cut.zip').write_bytes(pipe.data[:pipe.data.index(b'PK\1\2')])
    assert 'saved 2' in run('repair', d / 'cut.zip', d / 'fixed.zip')
    run('test', d / 'fixed.zip')


@test
def zip_prefixed(d):
    data = raw_zip([(b'a.txt', b'x' * 100)])
    (d / 'p.exe').write_bytes(b'MZ' + bytes(5000) + data)
    run('test', d / 'p.exe')


@test
def zip_many_entries(d):
    with zipfile.ZipFile(d / 'm.zip', 'w') as z:
        for i in range(70000):
            z.writestr(f'{i // 1000}/{i}.txt', b'%d' % i)
    run('modify', d / 'm.zip', '--delete=5/5000.txt')
    with zipfile.ZipFile(d / 'm.zip') as z:
        assert len(z.namelist()) == 69999 and z.read('69/69999.txt') == b'69999'
    run('test', d / 'm.zip')


@test
def exe(d):
    main = round_trip(d, 'a.exe', '--password=pw', bandizip=None)  # bz.exe opens only its own kind of EXE
    assert main.read_bytes()[:2] == EXE.read_bytes()[:2]


@test
def seven_zip(d):
    round_trip(d, 'a.7z')
    round_trip(fresh('seven_zip_split'), 'a.7z', '--volume=1000000')
    if BZ.exists():
        bz('c', '-y', '-r', d / 'theirs.7z', d / 'src' / 'data')
        run('test', d / 'theirs.7z')


@test
def lzma_interrupted(d):
    """7z and txz while they pack: a pause holds the threads, stopping does not wait for the blocks, nothing is left"""
    src = d / 'src'
    src.mkdir()
    rnd = random.Random(1)
    words = [rnd.randbytes(rnd.randrange(3, 12)) for _ in range(3000)]
    for i in range(6):
        (src / f'{i}.bin').write_bytes(b''.join(rnd.choices(words, k=1_500_000)))
    for name in ('a.7z', 'a.txz'):
        out = run('create', d / name, src, '--level=9', '--threads=4', '--interrupt=10', ok=2)
        told = dict(part.split('=') for part in out.split() if '=' in part)
        assert 'EJobCancelled' in out and 10 <= int(told['at']) < 90, out
        assert int(told['moved']) == 0 and int(told['stopped']) < 5000, out
        assert [p.name for p in d.iterdir()] == ['src'], list(d.iterdir())


@test
def tars(d):
    for kind in ('tar', 'tgz', 'txz', 'tzst'):
        x = fresh(f'tars_{kind}')
        main = round_trip(x, f'a.{kind}')
        if kind in ('tar', 'tgz', 'txz'):
            with tarfile.open(main) as t:
                assert '문서/읽어보기.txt' in t.getnames()


@test
def tar_by_others(d):
    for name, fmt, encoding in (('gnu', tarfile.GNU_FORMAT, 'utf-8'), ('pax', tarfile.PAX_FORMAT, 'utf-8'),
                                ('old', tarfile.USTAR_FORMAT, 'cp949')):
        with tarfile.open(d / f'{name}.tar', 'w', format=fmt, encoding=encoding) as t:
            info = tarfile.TarInfo('문서/한글.txt')
            info.size, info.mtime = 5, 1700000000
            t.addfile(info, io.BytesIO(b'hello'))
        page = ['--page=949'] if encoding == 'cp949' else []
        out = run('list', d / f'{name}.tar', *page)
        assert '문서/한글.txt|0|5|2023-11-15' in out, (name, out)


@test
def iso(d):
    src = d / 'src'
    (src / 'folder').mkdir(parents=True)
    (src / 'folder/한글 파일.txt').write_bytes(b'iso' * 1000)
    (src / 'read me.txt').write_bytes(b'top')
    run('create', d / 'a.iso', src, '--root=0')
    run('extract', d / 'a.iso', d / 'out')
    assert snapshot(src) == snapshot(d / 'out'), snapshot(d / 'out')
    bz('t', d / 'a.iso')


@test
def single(d):
    import gzip, lzma
    data = b'single file ' * 100000
    (d / '글.txt').write_bytes(data)
    for kind, opener in (('gz', gzip.open), ('xz', lzma.open), ('zst', None)):
        run('create', d / f'글.txt.{kind}', d / '글.txt')
        if opener:
            assert opener(d / f'글.txt.{kind}').read() == data
        run('extract', d / f'글.txt.{kind}', d / kind)
        assert (d / kind / '글.txt').read_bytes() == data
    run('create', d / 'two.gz', d / '글.txt', d / '글.txt.gz', ok=2)


@test
def others_by_bandizip(d):
    if not BZ.exists():
        return
    src = d / 'src'
    src.mkdir()
    (src / '한글.txt').write_bytes(b'text' * 5000)
    for kind in ('zipx', 'iso', 'tar', 'tgz', 'zip'):
        bz('c', '-y', f'-fmt:{kind}', d / f'b.{kind}', src / '한글.txt')
        out = run('extract', d / f'b.{kind}', d / kind)
        assert (d / kind / '한글.txt').read_bytes() == b'text' * 5000, (kind, out)
    bz('c', '-y', '-p:pw', d / 'enc.zip', src / '한글.txt')
    run('test', d / 'enc.zip', '--password=pw')
    bz('c', '-y', '-v:100KB', d / 'v.zip', tree_once(fresh('others_split')) / 'data')
    run('test', d / 'v.zip')


ALZIP = ROOT / 'tests' / 'data' / 'alzip'


@test
def alz_and_egg(d):
    """every method, cipher, split and solid, as Bandizip unpacks them"""
    for name, want in json.loads((ALZIP / 'expected.json').read_text(encoding='utf-8')).items():
        out = d / (name + '.out')
        run('extract', ALZIP / name, out, '--password=test1234')
        found = {p.relative_to(out).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest() if p.is_file() else None
                 for p in out.rglob('*')}
        assert found == want, (name, set(found.items()) ^ set(want.items()))


@test
def alz_and_egg_passwords(d):
    for name in ('enc_aes256.egg', 'enc_zip20.egg', 'lea256.egg', 'enc_deflate.alz'):
        run('test', ALZIP / name, ok=2)
        run('test', ALZIP / name, '--password=wrong', ok=2)


@test
def alz_and_egg_volumes(d):
    for part in ('split_store.vol2.egg', 'split_store.vol3.egg', 'split_store.a01'):
        run('test', ALZIP / part)
    shutil.copy(ALZIP / 'split_store.vol1.egg', d)
    shutil.copy(ALZIP / 'split_store.vol3.egg', d)
    run('list', d / 'split_store.vol1.egg', ok=2)
    # the names of the parts do not matter
    shutil.copy(ALZIP / 'split_store.vol2.egg', d / '가운데.egg')
    run('test', d / 'split_store.vol1.egg')


@test
def alz_and_egg_damaged(d):
    """told as a problem: no crash, no hang"""
    rnd = random.Random(3)
    files = [f for f in sorted(ALZIP.iterdir()) if f.suffix in ('.egg', '.alz') and 'split' not in f.name]
    told = 0
    for i in range(150):
        source = rnd.choice(files)
        data = bytearray(source.read_bytes())
        if i % 5 == 0:
            data = data[:rnd.randrange(len(data))]
        else:
            data[rnd.randrange(min(len(data), rnd.choice([100, 10 ** 9])))] ^= 1 << rnd.randrange(8)
        bad = d / f'{i}{source.suffix}'
        bad.write_bytes(data)
        r = subprocess.run([str(EXE), 'test', str(bad), '--password=test1234'], capture_output=True, timeout=20)
        assert r.returncode in (0, 1, 2), (bad, r.returncode)
        for word in (b'EAccess', b'ERange', b'EHeap', b'EOutOf', b'EInvalidPointer'):
            assert word not in r.stdout, (bad, r.stdout[-300:])
        told += r.returncode != 0
    assert told > 100, told


@test
def bzip2(d):
    rnd = random.Random(4)
    data = b''.join(rnd.choice([b'abc ' * 50, rnd.randbytes(90), bytes(700)]) for _ in range(9000))
    (d / 'a.bin.bz2').write_bytes(bz2.compress(data) + bz2.compress(b'second stream'))
    run('extract', d / 'a.bin.bz2', d / 'a')
    assert (d / 'a' / 'a.bin').read_bytes() == data + b'second stream'
    with tarfile.open(d / 't.tar.bz2', 'w:bz2') as t:
        for name, content in (('폴더/b.txt', b'hello'), ('big.bin', data)):
            info = tarfile.TarInfo(name)
            info.size = len(content)
            t.addfile(info, io.BytesIO(content))
    run('extract', d / 't.tar.bz2', d / 't')
    assert (d / 't' / '폴더' / 'b.txt').read_bytes() == b'hello' and (d / 't' / 'big.bin').read_bytes() == data
    bad = bytearray((d / 'a.bin.bz2').read_bytes())
    bad[len(bad) // 2] ^= 4
    (d / 'bad.bz2').write_bytes(bad)
    run('test', d / 'bad.bz2', ok=1)


@test
def not_an_archive(d):
    (d / 'x.zip').write_bytes(b'hello world' * 100)
    run('list', d / 'x.zip', ok=2)
    (d / 'empty.zip').write_bytes(b'')
    run('list', d / 'empty.zip', ok=2)
    run('list', d / 'missing.zip', ok=2)


def big(d):
    src = d / 'src'
    src.mkdir()
    block = random.Random(1).randbytes(1 << 20) + bytes(7 << 20)
    with open(src / 'big.bin', 'wb') as f:
        for _ in range(4500 // 8):
            f.write(block)
    print('   create', run('create', d / 'a.zip', src).split()[-1])
    print('   test', run('test', d / 'a.zip').split()[-1])
    bz('t', d / 'a.zip')
    run('create', d / 's.zip', src, '--level=0', '--volume=2000000000')
    run('test', d / 's.zip')


@test
def copy_whole(d):
    """'Save as': what Windows keeps of the file goes along, a stop leaves what was there"""
    source, target = d / 'a.zip', d / 'b.zip'
    source.write_bytes(random.Random(3).randbytes(3_000_000))
    with open(str(source) + ':Zone.Identifier' if os.name == 'nt' else os.devnull, 'w') as f:
        f.write('[ZoneTransfer]')
    os.utime(source, (1700000000, 1700000000))
    target.write_bytes(b'old')
    run('copy', source, target)
    assert target.read_bytes() == source.read_bytes() and target.stat().st_mtime == 1700000000
    assert os.name != 'nt' or open(str(target) + ':Zone.Identifier').read() == '[ZoneTransfer]'
    with open(source, 'wb') as f:
        for _ in range(40):
            f.write(random.randbytes(10_000_000))
    target.write_bytes(b'old')
    assert 'EJobCancelled' in run('copy', source, target, '--interrupt=5', ok=2)
    run('copy', d / 'missing.zip', target, ok=2)
    run('copy', target, d / 'no folder' / 'b.zip', ok=2)
    assert target.read_bytes() == b'old' and sorted(p.name for p in d.iterdir()) == ['a.zip', 'b.zip']


@test
def sums(d):
    data = random.Random(4).randbytes(2_500_001)
    (d / 'a').write_bytes(data)
    all = {'CRC32': f'{zlib.crc32(data):08x}', 'MD5': hashlib.md5(data).hexdigest(), 'SHA-1': hashlib.sha1(data).hexdigest(),
           'SHA-256': hashlib.sha256(data).hexdigest(), 'SHA-512': hashlib.sha512(data).hexdigest()}
    read = lambda *names: dict(line.split() for line in run('sums', d / 'a', *names).splitlines() if ' ' in line)
    assert read() == all
    assert read('SHA-256') == {'SHA-256': all['SHA-256']}


def main():
    wanted = [a for a in sys.argv[1:] if not a.startswith('--')]
    chosen = [t for t in TESTS if not wanted or t.__name__ in wanted] + ([big] if '--big' in sys.argv else [])
    failed = 0

    def one(t):
        try:
            t(fresh(t.__name__))
            return t.__name__, None
        except Exception as e:
            at = [f.lineno for f in __import__('traceback').extract_tb(e.__traceback__)][1:]
            return t.__name__, f'{type(e).__name__} at line {at}: {e}'
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        for name, problem in pool.map(one, chosen):
            print('ok  ' if problem is None else 'FAIL', name, '' if problem is None else '\n     ' + problem[:1800])
            failed += problem is not None
    print(f'{len(chosen) - failed}/{len(chosen)} passed' + ('' if BZ.exists() else ' (bz.exe not installed: not compared)'))
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
