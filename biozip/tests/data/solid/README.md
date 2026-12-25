# 솔리드 RAR 4 시험 파일

RAR 4를 만드는 무료 프로그램이 없어서 `tests/rar4.py`로 만들었다. LZ, PPMd, 필터(e8, e8e9, delta, audio, rgb, itanium), 묶지 않은 파일이 한 압축 파일에 들어 있다. PPMd로 묶은 부분은 libarchive의 모델에 RAR의 산술 부호기를 붙여 만들었다.

`locked.rar`와 `names.part*.rar`의 암호는 `비밀 pw`이고, `names`는 파일 이름도 암호화했다. `expected.json`은 7-Zip으로 푼 결과의 SHA-256이다.
