# 암호 걸린 7Z, RAR 시험 파일

- `*.7z`: 7-Zip 26.05로 만들었다. 암호는 `비밀 pw`.
- `rar4_*.rar`, `rar5_*.rar`: [libarchive](https://github.com/libarchive/libarchive)의 시험 파일 `test_read_format_*.rar.uu`를 푼 것이다(BSD 2-Clause). 암호는 `password`이고, 파일마다 `This is from a.txt`처럼 자기 이름이 적혀 있다. `rar4_encrypted.rar`와 `rar5_encrypted.rar`는 `a.txt`와 `c.txt`에 암호가 없고 `d.txt`의 암호는 `password2`다.
- `r4*.rar`, `r5*.rar`: libarchive의 암호 없는 분할 RAR(`test_rar_multivolume_multiple_files`, `test_read_format_rar5_multiarchive_solid`)을 손으로 암호화했다. 파일 이름도 암호화했고 암호는 `비밀 pw`다.

`expected.json`은 7-Zip으로 푼 결과의 SHA-256이다.

## libarchive

Copyright (c) 2003-2018 The libarchive authors. All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer in this position and unchanged.
2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE AUTHOR(S) "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE AUTHOR(S) BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
