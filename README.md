# 과로사 영도 수집기 · Windows GPUI

[Windows x64 최신 ZIP 다운로드](https://github.com/MedeiaBeliar/goarosa-gpui/releases/latest) · [영도 파인더](https://morialuluka.com/goarosa/)

Windows 10/11 x64에서 ZIP을 풀고 **goarosa-collector.exe**를 실행하세요. 설치하지 않아도 됩니다. 서명되지 않은 프로그램이므로 다운로드 페이지의 SHA-256과 일치하는지 확인하세요. 관리자 권한은 필요 없습니다.

## 내 후원 찾기

[투네이션 내정보 → 후원내역](https://toon.at/donator/mypage/donation-history) 우측 하단에서 CSV를 다운로드합니다. **후원 CSV 선택**에서 과로사1 영상 후원만 불러옵니다. UTF-8과 EUC-KR을 지원합니다.

- 같은 날짜와 영상 ID의 공개 기록, 닉네임과 금액이 맞는 방송 문구 시각을 표시합니다. 후보가 없으면 직접 탐색할 수 있습니다.
- **방송 확인**을 눌러 직접 재생을 확인합니다. 1초씩 조정하거나 01:21:11처럼 시각을 복사해 **시각 붙여넣기**로 입력하세요. 직접 제보하면 날짜, 방송·원본 영상 ID와 재생 위치만 보냅니다.
- CSV와 닉네임, 후원 금액 원문은 전송하지 않습니다. 대조할 방송 ID로 자료를 요청합니다. **내역 지우기**나 앱 종료로 메모리에서 지울 수 있습니다.

## 공동 OCR 수집

1. Windows 한국어 OCR 언어 기능이 필요합니다. 이전·다음으로 방송을 선택하거나 공개 아카이브 링크를 복사한 뒤 **방송 링크 붙여넣기**를 누릅니다.
2. 해당 방송의 처음부터 시작하는, 사용할 권한이 있는 H.264 MP4 파일을 선택합니다. 720p 이상 16:9 권장. 영상은 기기에서 분석하며 오디오는 사용하지 않습니다.
3. 화면 왼쪽에서 3초 간격으로 후원 문구를 읽습니다. 글자 크기·화면 배치·오독과 짧은 노출로 누락될 수 있습니다. 문구가 처음 나온 때와 실제 재생 시작은 다를 수 있습니다.
4. **결과 공유**를 확인해야 방송 ID와 암호화한 시각이 관리자에게 전달됩니다. 별도 검토 자료로 보관합니다. 닉네임·금액을 추측하면 시각을 확인할 수 있습니다. [보관·삭제 안내](https://morialuluka.com/goarosa/privacy.html)

## 성능

CPU 상한은 Windows Job Object로 5~100% 범위에서 5%씩 바꿀 수 있습니다. 설정이 적용되지 않으면 화면에 표시됩니다. GPU 디코딩은 선택 사항입니다. NVIDIA NVDEC 호환 카드와 최신 드라이버가 필요합니다. 오류가 나면 GPU를 끄고 CPU로 다시 시작하세요. Windows OCR은 별도이며 모든 처리 단계가 GPU에서 실행되는 것은 아닙니다. 영상 프레임은 Rust로 MP4를 읽고 OpenH264 또는 NVDEC로 디코딩합니다. FFmpeg, Python, Node.js는 필요 없습니다.

## 소스 빌드

Windows x64, Rust 1.100.1 MSVC, Visual Studio C++ 빌드 도구 및 Windows SDK를 사용했습니다.

```powershell
cargo build --release --locked
cargo test --release --locked
```

기본 테스트에는 합성 CSV와 암호화 호환성 검사가 포함됩니다. 공개 카탈로그와 GPU 테스트는 기본적으로 제외됩니다. 한국어 언어 기능과 NVDEC가 있는 PC에서 TEST_VIDEO 환경 변수에 사용 가능한 영상 경로를 지정하고 `cargo test --release --locked -- --include-ignored`로 실행하세요.
