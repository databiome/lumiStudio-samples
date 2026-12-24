"""What run.py does not cover: RAR and locked 7Z, disc images, DEB and RPM, updates in place, links, damaged files.

    cargo build --release -p ziome-cli      (first)
    python tests/more.py [name ...]"""
import hashlib, json, os, random, shutil, subprocess, sys, zipfile
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
import run as base, udf_images
from run import EXE, ROOT, SEVEN, run, seven, snapshot, tree, tree_once

base.TESTS.clear()
test = base.test
DATA = ROOT / 'tests' / 'data'
# UnRAR takes passwords in the code page of Windows: a Korean one needs a Korean system
NOT_KOREAN = os.name == 'nt' and __import__('locale').getencoding() != 'cp949'


def as_expected(d, kind, passwords):
    for name, want in json.loads((DATA / kind / 'expected.json').read_text(encoding='utf-8')).items():
        if name.startswith('r5solidmulti'):
            continue  # locked by hand for lumiZip's reader; RARLAB's own UnRAR refuses it
        password = next(p for start, p in passwords if name.startswith(start))
        if NOT_KOREAN and name.endswith('.rar') and password and not password.isascii():
            continue
        out = d / (name + '.out')
        want = {k: v for k, v in want.items() if v}
        run('extract', DATA / kind / name, out, *([f'--password={password}'] if password else []), ok=(0, 1))
        found = {k: v for k, v in snapshot(out).items() if v != 'folder'}
        assert found == want, (name, set(found.items()) ^ set(want.items()))


@test
def locked(d):
    as_expected(d, 'locked', [('rar', 'password'), ('', '비밀 pw')])
    assert 'd.txt' in run('test', DATA / 'locked/rar5_encrypted.rar', '--password=password', ok=1)  # it has another one
    for name in ('names.7z', 'rar5_encrypted_filenames.rar', 'rar4_encrypted_filenames.rar'):
        run('list', DATA / 'locked' / name, ok=2)
        run('test', DATA / 'locked' / name, '--password=wrong', ok=2)


@test
def solid_rar(d):
    as_expected(d, 'solid', [('solid', None), ('split', None), ('', '비밀 pw')])


@test
def seven_locked(d):
    run('create', d / 'a.7z', tree_once(d), '--root=0', '--password=비밀 pw')
    run('list', d / 'a.7z', ok=2)
    run('test', d / 'a.7z', '--password=wrong', ok=2)
    run('extract', d / 'a.7z', d / 'out', '--password=비밀 pw')
    assert snapshot(d / 'src') == snapshot(d / 'out')
    seven('t', '-p비밀 pw', d / 'a.7z')
    if not SEVEN.exists():
        return
    seven('a', '-ptheirs', '-m0=PPMd', d / 'b.7z', d / 'src' / 'data')
    run('test', d / 'b.7z', '--password=theirs')
    run('test', d / 'b.7z', '--password=wrong', ok=2)


@test
def udf_by_hand(d):
    want = udf_images.by_hand(d / 'a.iso')
    out = run('extract', d / 'a.iso', d / 'out', ok=1)
    assert 'broken' in out and 'link' in out, out
    for name, data in want.items():
        assert (d / 'out' / name).read_bytes() == data, name
    udf_images.by_hand(d / 'packets.iso', spared=True)
    assert 'CD-R' in run('list', d / 'packets.iso', ok=2)


@test
def discs_by_others(d):
    maker = shutil.which('genisoimage')
    if not maker:
        return
    src = d / 'src'
    (src / 'folder/below').mkdir(parents=True)
    (src / 'folder/한글 파일.txt').write_bytes(b'iso' * 1000)
    (src / 'folder/below/a long name with spaces and more.data').write_bytes(b'x' * 5000)
    (src / 'empty').write_bytes(b'')
    for kind in (['-J', '-joliet-long'], ['-R'], ['-J', '-R'], ['-udf', '-allow-limited-size']):
        name = d / (kind[0] + '.iso')
        subprocess.run([maker, '-quiet', '-input-charset', 'utf-8', *kind, '-o', str(name), str(src)], check=True, capture_output=True)
        out = d / ('out' + kind[0])
        run('extract', name, out)
        assert snapshot(out) == snapshot(src), (kind, snapshot(out))


@test
def iso_read_by_others(d):
    run('create', d / 'a.iso', tree_once(d) / 'data', d / 'src' / '문서')
    seven('x', d / 'a.iso', f'-o{d / "out"}')
    if SEVEN.exists():
        assert {k: v for k, v in snapshot(d / 'out').items()} == {k: v for k, v in snapshot(d / 'src').items() if k.startswith(('data', '문서'))}


@test
def packages(d):
    if shutil.which('dpkg-deb'):
        (d / 'p/DEBIAN').mkdir(parents=True)
        (d / 'p/DEBIAN/control').write_text('Package: a\nVersion: 1\nArchitecture: all\nMaintainer: me <a@b.c>\nDescription: x\n')
        (d / 'p/hello').write_text('hello')
        subprocess.run(['dpkg-deb', '--root-owner-group', '-b', str(d / 'p'), str(d / 'a.deb')], check=True, capture_output=True)
        out = run('list', d / 'a.deb')
        assert 'debian-binary|' in out and 'data.tar' in out, out
        run('test', d / 'a.deb')
    if shutil.which('rpmbuild'):
        (d / 'a.spec').write_text('Name: a\nVersion: 1\nRelease: 1\nSummary: x\nLicense: MIT\nBuildArch: noarch\n%description\nx\n%install\n'
                                  'mkdir -p %{buildroot}/usr/share/a\necho hello > %{buildroot}/usr/share/a/hello\n%files\n/usr/share/a/hello\n')
        subprocess.run(['rpmbuild', '-bb', '--define', f'_topdir {d / "r"}', str(d / 'a.spec')], check=True, capture_output=True)
        run('extract', next((d / 'r').rglob('*.rpm')), d / 'rpm')
        assert (d / 'rpm/usr/share/a/hello').read_text() == 'hello\n'


@test
def update(d):
    src = tree_once(d)
    run('create', d / 'a.zip', src)
    before = (d / 'a.zip').read_bytes()
    out = run('update', d / 'a.zip', src)
    assert 'added: 0, changed: 0, removed: 0, touched: 0' in out and (d / 'a.zip').read_bytes() == before, out
    (src / 'photo.jpg').write_bytes(b'new')
    (src / '더한 것.txt').write_text('new')
    os.utime(src / 'data/random.bin', (1600000000, 1600000000))
    (src / 'data/one.bin').unlink()
    out = run('update', d / 'a.zip', src)
    assert 'added: 1, changed: 1, removed: 0, touched: 1' in out, out
    after = (d / 'a.zip').read_bytes()
    assert after.startswith(before[:before.rindex(b'PK\1\2')][:1000])
    out = run('update', d / 'a.zip', src, '--sync=1')
    assert 'removed: 1' in out, out
    run('extract', d / 'a.zip', d / 'out')
    assert snapshot(d / 'out/src') == snapshot(src)
    with zipfile.ZipFile(d / 'a.zip') as z:
        assert z.testzip() is None
    assert sorted(p.name for p in d.iterdir()) == ['a.zip', 'out', 'src']
    # broken off half way: the next one that opens it goes back
    whole = (d / 'a.zip').read_bytes()
    crc = __import__('zlib').crc32(whole[-65536:])
    (d / 'a.zip').write_bytes(whole + b'half an update')
    (d / 'a.zip.ziome.undo').write_text(f'{len(whole)} {crc:08X}')
    run('test', d / 'a.zip')
    assert (d / 'a.zip').read_bytes() == whole and not (d / 'a.zip.ziome.undo').exists()


@test
def update_with_other_files(d):
    """a journal that does not go with the archive cuts nothing"""
    run('create', d / 'a.zip', tree_once(d))
    whole = (d / 'a.zip').read_bytes()
    (d / 'a.zip.ziome.undo').write_text('1000 12345678')
    run('test', d / 'a.zip')
    assert (d / 'a.zip').read_bytes() == whole


@test
def links(d):
    if os.name == 'nt':
        return
    src = d / 'src'
    (src / 'in').mkdir(parents=True)
    (src / 'in/tool').write_text('#!/bin/sh\n')
    os.chmod(src / 'in/tool', 0o755)
    os.symlink('in/tool', src / 'link')
    os.symlink('../../../etc/passwd', src / 'in/evil')
    for name in ('a.zip', 'a.7z', 'a.tar', 'a.tgz'):
        run('create', d / name, src)
        out = d / (name + '.out')
        told = run('extract', d / name, out, ok=1)
        assert 'in/evil' in told, told
        assert os.readlink(out / 'src/link') == 'in/tool' and not os.path.lexists(out / 'src/in/evil'), name
        assert os.stat(out / 'src/in/tool').st_mode & 0o777 == 0o755, name


@test
def links_lead_nowhere(d):
    """an archive that makes a link and then writes through it"""
    if os.name == 'nt':
        return
    import io, tarfile
    outside = d / 'outside'
    outside.mkdir()
    with tarfile.open(d / 'a.tar', 'w') as t:
        for target in (str(outside), '../outside'):
            i = tarfile.TarInfo('a')
            i.type, i.linkname = tarfile.SYMTYPE, target
            t.addfile(i)
        i = tarfile.TarInfo('a/x.txt')
        i.size = 1
        t.addfile(i, io.BytesIO(b'x'))
    run('extract', d / 'a.tar', d / 'out', ok=(0, 1))
    assert not list(outside.iterdir())


@test
def damaged(d):
    """told as a problem: no crash, no hang"""
    src = d / 'src'
    (src / 'b').mkdir(parents=True)
    rnd = random.Random(5)
    for i in range(6):
        (src / 'b' / f'{i}.txt').write_bytes(rnd.randbytes(2000) + b'words and words ' * 400)
    names = ['a.zip', 'z.zip', 'p.zip', 'a.7z', 'p.7z', 'a.tar', 'a.tgz', 'a.txz', 'a.tzst', 'a.iso']
    for n in names:
        run('create', d / n, src, *(['--password=test1234'] if n[0] == 'p' else []), *(['--zstd=1'] if n[0] == 'z' else []))
    udf_images.by_hand(d / 'u.iso')
    files = [d / n for n in names + ['u.iso']] + [DATA / 'solid/solid.rar', DATA / 'locked/rar5_solid_encrypted.rar']
    told = 0
    for i in range(520):
        source = files[i % len(files)]
        data = bytearray(source.read_bytes())
        if i % 5 == 0:
            data = data[:rnd.randrange(len(data))]
        else:
            for _ in range(rnd.choice([1, 1, 8])):
                near_end = rnd.random() < .5
                at = rnd.randrange(min(len(data), 400))
                data[-1 - at if near_end else rnd.choice([at, rnd.randrange(len(data))])] ^= 1 << rnd.randrange(8)
        bad = d / f'bad{source.suffix}'
        bad.write_bytes(data)
        r = subprocess.run([str(EXE), 'test', str(bad), '--password=test1234'], capture_output=True, timeout=30)
        if r.returncode not in (0, 1, 2):
            keep = ROOT / 'out' / f'crash{i}{source.suffix}'
            shutil.copy(bad, keep)
            raise AssertionError((source.name, keep, r.returncode, r.stderr[-600:]))
        told += r.returncode != 0
    assert told > 250, told


@test
def repair_damaged(d):
    run('create', d / 'a.zip', tree_once(d))
    whole = (d / 'a.zip').read_bytes()
    rnd = random.Random(6)
    for i in range(12):
        data = bytearray(whole)
        for _ in range(3):
            data[rnd.randrange(len(data))] ^= 255
        (d / 'bad.zip').write_bytes(data[:rnd.randrange(len(data) // 2, len(data))])
        out = run('repair', d / 'bad.zip', d / 'fixed.zip', ok=(0, 1))
        assert 'saved' in out
        run('test', d / 'fixed.zip')


CLI = Path(os.environ.get('ZIOME') or EXE.with_name(EXE.name.replace('enginetest', 'ziome-cli')))


def cli(*args, ok=0, at=None, given=None):
    r = subprocess.run([str(CLI), *map(str, args)], capture_output=True, timeout=300, cwd=at, input=given)
    out = (r.stdout + r.stderr).decode('utf-8', 'replace')
    assert r.returncode == ok, f'exit {r.returncode}, expected {ok}: {args}\n{out[-1500:]}'
    return out


@test
def command_line(d):
    src = tree_once(d)
    want = {'src/' + k: v for k, v in snapshot(src).items()} | {'src/': 'folder'}
    for name in ('a.zip', 'a.7z', 'a.tar.gz', 'a.tzst', 'a.iso'):
        cli('c', name, 'src', at=d)
        cli('t', name, at=d)
        cli('x', name, '-o:' + str(d / ('o' + name)), at=d)
        assert snapshot(d / ('o' + name)) == want, name
        cli('df', name, 'src', at=d)
    (src / 'photo.jpg').write_bytes(b'other')
    assert '다름: src/photo.jpg' in cli('df', 'a.zip', 'src', at=d, ok=1)
    # another password, another format
    cli('pw', 'a.zip', '-np:새 암호', at=d)
    cli('t', 'a.zip', at=d, ok=1)
    cli('cv', 'a.zip', '-fmt:7z', '-p:새 암호', '-o:' + str(d / 'cv'), at=d)
    cli('t', d / 'cv/a.7z', ok=1)
    cli('pw', d / 'cv/a.7z', '-p:새 암호', '-np:')
    cli('x', d / 'cv/a.7z', '-o:' + str(d / 'cv/out'))
    assert snapshot(d / 'cv/out') == want
    # the same files again, also in a format without checksums: nothing is doubled
    cli('x', 'a.tar.gz', '-aou', '-o:' + str(d / 'oa.tar.gz'), at=d)
    assert snapshot(d / 'oa.tar.gz') == want
    # what is there already
    (d / 'cv/out/src/photo.jpg').write_bytes(b'mine')
    cli('x', d / 'cv/a.7z', '-aos', '-o:' + str(d / 'cv/out'))
    assert (d / 'cv/out/src/photo.jpg').read_bytes() == b'mine'
    cli('x', d / 'cv/a.7z', '-aou', '-o:' + str(d / 'cv/out'))
    assert (d / 'cv/out/src/photo (2).jpg').exists() and len(snapshot(d / 'cv/out')) == len(want) + 1


@test
def command_line_edits(d):
    src = tree_once(d)
    out = cli('s', src)
    assert (d / 'src.zip').exists()
    assert '추가 0, 변경 0, 삭제 0' in cli('s', src)
    (d / '추가.txt').write_text('x')
    cli('a', d / 'src.zip', d / '추가.txt', '-into:새 폴더')
    cli('rn', d / 'src.zip', 'src/data', '자료')
    cli('d', d / 'src.zip', 'src/문서')
    cli('cm', d / 'src.zip', '-cmt:메모')
    with zipfile.ZipFile(d / 'src.zip') as z:
        names = z.namelist()
        assert z.testzip() is None and z.comment.decode() == '메모'
        assert '새 폴더/추가.txt' in names and '자료/one.bin' in names and not [n for n in names if n.startswith('src/문서')]
    (d / 'x').mkdir()
    (d / 'x/one').write_bytes(b'same' * 100)
    (d / 'x/two').write_bytes(b'same' * 100)
    assert '× 2' in cli('dup', d / 'x')
    assert hashlib.sha512(b'same' * 100).hexdigest() in cli('h', d / 'x/one')
    (d / 'x/setup.exe').write_bytes(b'MZ')
    cli('c', d / 'mail.zip', d / 'x', '-mail')
    assert 'x/setup.ex_' in cli('l', d / 'mail.zip')
    cli('x', d / 'mail.zip', '-mail', '-o:' + str(d / 'mail'))
    assert (d / 'mail/x/setup.exe').exists()
    cli('c', d / 'g.zip', d / 'x', '-del')
    assert not (d / 'x').exists()


@test
def self_extracting(d):
    if sys.platform == 'darwin':
        return
    cli('c', d / 'a.exe', tree_once(d), '-p:pw')
    (d / 'to').mkdir()
    shutil.copy(d / 'a.exe', d / 'to')
    # a test beside this one that starts a program just now still holds the copied file open
    __import__('time').sleep(1)
    r = subprocess.run([str(d / 'to/a.exe')], input=(str(d / 'out') + '\npw\n\n').encode(), capture_output=True, timeout=60)
    assert r.returncode == 0, (r.stdout + r.stderr).decode()
    assert snapshot(d / 'out/src') == snapshot(d / 'src')


if __name__ == '__main__':
    base.main()
