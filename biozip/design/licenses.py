"""Collects the licences of everything the program is built with into THIRD-PARTY.md: python design/licenses.py"""
import collections, json, re, subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
meta = json.loads(subprocess.run(['cargo', 'metadata', '--format-version', '1', '--locked'], cwd=ROOT, capture_output=True, check=True).stdout)
own = set(meta['workspace_members'])
# what is linked into the programs: not the tools that build them
nodes = {n['id']: n for n in meta['resolve']['nodes']}
seen, todo = set(), list(own)
while todo:
    at = todo.pop()
    if at in seen:
        continue
    seen.add(at)
    todo += [d['pkg'] for d in nodes[at]['deps'] if any(k['kind'] is None for k in d['dep_kinds'])]
packages = sorted((p for p in meta['packages'] if p['id'] in seen - own), key=lambda p: (p['name'], p['version']))
texts = collections.OrderedDict()
out = ['# BioZip에 들어 있는 오픈소스', '',
       'BioZip은 MIT 라이선스입니다. 화면의 기능 구성, UDF 읽기, 시험의 일부는 Youngje Ahn(civilian7)의 lumiZip(MIT)에서 가져왔습니다.', '',
       'RAR 풀기에는 Alexander Roshal의 UnRAR 소스를 씁니다. **UnRAR 소스로 RAR 압축 프로그램을 만들거나 RAR 압축 방식을 재현할 수 없습니다.**', '',
       '글꼴 Pretendard GOV는 SIL Open Font License 1.1입니다(전문은 `ui/fonts/OFL.txt`).', '', '| 이름 | 버전 | 라이선스 |', '|---|---|---|']
for p in packages:
    out.append(f"| [{p['name']}]({p['repository'] or 'https://crates.io/crates/' + p['name']}) | {p['version']} | {p['license'] or '파일 참고'} |")
    folder = Path(p['manifest_path']).parent
    for f in sorted(folder.rglob('*')):
        inside = f.relative_to(folder)
        if f.is_file() and len(inside.parts) <= 4 and re.match(r'(?i)^(li[cs]en[cs]e|copying|notice)', f.name) and f.suffix.lower() in ('', '.md', '.txt', '.mit') and f.stat().st_size < 60000:
            text = f.read_text(encoding='utf-8', errors='replace').strip().replace('\r', '')
            texts.setdefault(re.sub(r'\s+', ' ', text), (text, []))[1].append(p['name'])
out += ['', '## 라이선스 전문']
for text, names in texts.values():
    out += ['', '### ' + ', '.join(dict.fromkeys(names)), '', '```', text.replace('```', "'''"), '```']
(ROOT / 'THIRD-PARTY.md').write_text('\n'.join(out) + '\n', encoding='utf-8')
print(len(packages), 'packages', len(texts), 'texts')
