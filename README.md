# 과로사 영도 수집기 · Windows GPUI

[Windows x64 최신 ZIP 다운로드](https://github.com/MedeiaBeliar/goarosa-gpui/releases/latest) · [영도 파인더](https://morialuluka.com/goarosa/)

Windows 10/11 x64에서 ZIP을 풀고 **goarosa-collector.exe**를 실행하세요. 설치하지 않아도 됩니다. 서명되지 않은 프로그램이므로 다운로드 페이지의 SHA-256과 일치하는지 확인하세요. 관리자 권한은 필요 없습니다.

## 내 후원 찾기

[투네이션 내정보 → 후원내역](https://toon.at/donator/mypage/donation-history) 우측 하단에서 CSV를 다운로드합니다. **후원 CSV 선택**에서 과로사1 영상 후원만 불러옵니다. UTF-8과 EUC-KR을 지원합니다.

- 같은 날짜와 영상 ID의 공개 기록, 닉네임과 금액이 맞는 방송 문구 시각을 표시합니다. 후보가 없으면 직접 탐색할 수 있습니다.
- **방송 확인**을 눌러 직접 재생을 확인합니다. 1초씩 조정하거나 01:21:11처럼 시각을 복사해 **시각 붙여넣기**로 입력하세요. 직접 제보하면 날짜, 방송·원본 영상 ID와 재생 위치만 보냅니다.
- CSV와 닉네임, 후원 금액 원문은 전송하지 않습니다. 대조할 방송 ID로 자료를 요청합니다. **내역 지우기**나 앱 종료로 메모리에서 지울 수 있습니다.

## 공동 OCR 수집

**공동 OCR 수집 → 자동 수집 시작**을 누르고 전송 안내를 확인하세요. 로컬 영상 파일 없이 미수집 방송을 한 편씩 배정받습니다. Windows 한국어 OCR 언어 기능이 필요합니다.

- 첫 실행 시 [yt-dlp](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.12)와 [Deno](https://github.com/denoland/deno/releases/tag/v2.9.10)를 GitHub에서 약 68MB 받아 SHA-256을 확인합니다. 도구는 `%LOCALAPPDATA%\GoarosaCollector`에 저장합니다. 별도로 Python, Node.js, FFmpeg를 설치할 필요가 없습니다.
- 공개 아카이브의 720p H.264 영상만 YouTube에서 스트리밍합니다. 오디오를 요청하지 않으며 영상 파일을 저장하지 않습니다. 장시간 방송은 수 GB를 사용할 수 있습니다. 재생 권한이 있는 방송만 분석하세요.
- 영상 왼쪽의 문구 영역을 3초마다 확인합니다. 글자의 위치와 색상으로 같은 배너를 추적하고, 반복해서 일치한 닉네임·금액 후보 중 최다 득표가 동률이면 보류합니다. 글자 크기, 배치와 오독에 따라 누락될 수 있고 문구 시각과 실제 재생 시작은 다를 수 있습니다.
- 한 편이 끝나면 방송 ID와 암호화된 문구 시점을 검토용으로 전송하고 다음 방송을 받습니다. 닉네임과 금액을 추측하면 시점을 확인할 수 있습니다. 원본 영상과 화면은 전송하지 않습니다. [보관·삭제 안내](https://morialuluka.com/goarosa/privacy.html)
- **중지**하면 진행 중인 분석을 취소하고 배정을 반환합니다. 앱이 비정상 종료되면 마지막 갱신 후 5분 뒤 배정이 풀립니다. 미완료 영상은 다음 수집 때 처음부터 분석합니다. 반복 확인된 문구가 없으면 결과를 보내지 않고 해당 방송을 이번 실행에서 보류합니다. 연속 3편 또는 누적 8편이 보류되거나 429 요청 제한, 스트리밍 실패, 전송 오류가 발생하면 자동 수집이 멈춥니다.
- 직접 파일을 분석할 때는 이전·다음 또는 방송 링크 붙여넣기로 대상을 선택하고 처음부터 포함된 H.264 MP4를 선택하세요. 이 경우 **결과 공유**를 눌러야 전송됩니다.

## 성능

CPU 상한은 Windows Job Object로 5~100% 범위에서 5%씩 바꿀 수 있습니다. 설정이 적용되지 않으면 화면에 표시됩니다. GPU 디코딩은 선택 사항입니다. NVIDIA NVDEC 호환 카드와 최신 드라이버가 필요합니다. 오류가 나면 GPU를 끄고 CPU로 다시 시작하세요. Windows OCR은 별도이며 모든 처리 단계가 GPU에서 실행되는 것은 아닙니다. 영상 프레임은 Rust로 MP4를 읽고 OpenH264 또는 NVDEC로 디코딩합니다. FFmpeg, Python, Node.js는 필요 없습니다.

## 소스 빌드

Windows x64, Rust 1.100.1 MSVC, Visual Studio C++ 빌드 도구 및 Windows SDK를 사용했습니다.

```powershell
cargo build --release --locked
cargo test --release --locked
```

기본 테스트에는 합성 CSV와 암호화 호환성 검사가 포함됩니다. 공개 카탈로그와 GPU, 실시간 배정 테스트는 기본적으로 제외됩니다. 한국어 언어 기능과 NVDEC가 있는 PC에서 TEST_VIDEO 환경 변수에 사용 가능한 영상 경로를 지정하고 `cargo test --release --locked -- --include-ignored`로 실행하세요. 이 명령은 실제 운영 배정을 잠시 사용하며 24초 구간을 스트리밍한 뒤 결과를 전송하지 않고 반환합니다.
