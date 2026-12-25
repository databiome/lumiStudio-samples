# BioZip

<img src="app/icons/128x128.png" width="96" alt=""> <img src="design/pack/zip.svg" width="96" alt=""> <img src="design/pack/7z.svg" width="96" alt="">

**Rust로 만든 가벼운 압축 프로그램입니다.** 이름은 biome(생물 군계)과 ZIP을 합쳤습니다. 여러 파일이 한곳에서 어울려 사는 작은 생태계라는 뜻입니다. 0.1.1까지의 이름은 Ziome입니다.

[lumiZip](../lumiZip)을 바탕으로 엔진, 화면, 명령줄을 모두 Rust와 웹 표준으로 새로 만들었습니다. Windows, macOS, Linux에서 빌드합니다.

![압축 파일을 연 화면](docs/archive.png)

## 형식

| | 형식 |
|---|---|
| 압축 | ZIP, ZIP(Zstandard), 7Z, TAR, TAR.GZ, TAR.XZ, TAR.ZST, ISO, GZ, XZ, ZST, EXE(스스로 풀리는 파일, macOS 제외) |
| 풀기 | 위 형식과 RAR, ALZ, EGG, BZ2, CAB, DEB, RPM, UDF 이미지 |
| 수정 | 나누지 않은 ZIP: 추가, 삭제, 이름, 설명 |
| 암호 | ZIP과 7Z는 AES-256으로 걸고 푼다. ZipCrypto, RAR, ALZ, EGG의 암호는 푼다 |

## 하는 일

- 풀지 않고 미리 보기: 그림, 글, CSV와 엑셀, 압축 파일 속 압축 파일
- 폴더 보관: 다시 보관하면 바뀐 파일만 넣고, 도중에 끊기면 이전 상태로 되돌린다
- 형식 변환, 암호 변경, 폴더와 비교, 중복 파일 찾기, 체크섬, 손상된 ZIP 복구
- 나누어 압축하기, `.gitignore` 적용, 메일용 확장자, Mac에서 온 한글 이름 합치기

## lumiZip에 있지만 아직 없는 것

- WIM, ESD, VHD, VHDX, IMG, DMG, MSI 풀기
- 복구 파일(PAR2) 만들기와 되살리기, 원본을 지우면서 풀기
- 7Z 안의 파일 추가와 삭제, 새 폴더, 파일마다 설명 쓰기
- 파일을 창 밖으로 끌어서 풀기, 암호 관리자, 압축 프로필, 백신 검사(AMSI), 영어 화면, 첫 화면 배치와 로고
- 탐색기 메뉴에서 여러 파일을 한꺼번에 고르기

## 빌드

[Rust](https://rustup.rs)와 Node.js가 필요합니다. Linux에서는 `libwebkit2gtk-4.1-dev`도 필요합니다.

```
cargo build --release -p biozip-cli
mkdir -p app/bin
cp target/release/biozip-cli app/bin/biozip-cli-$(rustc -vV | sed -n 's/host: //p')
npx @tauri-apps/cli@2 build
```

Windows에서는 두 이름 모두 끝에 `.exe`를 붙입니다. GitHub Actions(`.github/workflows/biozip.yml`)가 세 시스템의 설치 파일을 만들고, `biozip-v0.1.0` 같은 태그를 올리면 릴리스에 넣습니다.

## 구조

| 위치 | 내용 |
|---|---|
| `crates/core` | 압축 엔진. 화면을 모른다 |
| `crates/cli` | 명령줄 `biozip-cli`와 시험용 `enginetest` |
| `app` | Tauri 프로그램: 창, 작업, 미리 보기, Windows 등록 |
| `ui` | 화면. 빌드 도구 없이 HTML, CSS, JavaScript만 쓴다 |
| `design` | 아이콘과 라이선스 목록을 만드는 스크립트. `design/pack`은 형식별 아이콘 원본(SVG) |
| `tests` | `run.py`는 lumiZip의 엔진 시험, `more.py`는 새로 더한 시험 |

화면은 [Modern Web Guidance](https://github.com/databiome/modern-web-guidance-src)의 색 토큰 구조와 권장 방식(`dialog`, `popover`, 명암과 대비 설정, 보이는 줄만 그리기)을 따릅니다.

## 라이선스

[MIT](LICENSE). 함께 쓰는 오픈소스는 [THIRD-PARTY.md](THIRD-PARTY.md)에 있습니다. RAR 풀기에 쓰는 UnRAR 소스로는 RAR 압축 프로그램을 만들 수 없습니다.
