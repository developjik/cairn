# 성능 기준선

각 PR의 Perf 검증에서 측정한 기준선을 누적 기록한다.

## PR-01. 워크스페이스 초기화 (2026-12-26)

측정 환경: macOS(arm64, Apple Silicon), Rust 1.99.1, 의존성 없는 2크레이트 골격.

| 지표 | 측정값 | 프로브 | 실패 기준 | 판정 |
| --- | --- | --- | --- | --- |
| 클린 릴리스 빌드 시간 | 0.275s | `rm -rf target/release && time cargo build --release -p ks-app` | 릴리스 빌드 실패 | 통과 |
| 단일 바이너리 크기 | 360,048 bytes (352K) | `ls -lh target/release/ks` | 20MB 초과 | 통과 |

`target/release/ks --version`은 `ks 0.1.0`을 출력하고 종료 코드 0으로 끝난다.
