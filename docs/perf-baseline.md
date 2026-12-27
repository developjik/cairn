# 성능 기준선

각 PR의 Perf 검증에서 측정한 기준선을 누적 기록한다.

## PR-01. 워크스페이스 초기화 (2026-12-26)

측정 환경: macOS(arm64, Apple Silicon), Rust 1.99.1, 의존성 없는 2크레이트 골격.

| 지표 | 측정값 | 프로브 | 실패 기준 | 판정 |
| --- | --- | --- | --- | --- |
| 클린 릴리스 빌드 시간 | 0.275s | `rm -rf target/release && time cargo build --release -p cairn-app` | 릴리스 빌드 실패 | 통과 |
| 단일 바이너리 크기 | 360,048 bytes (352K) | `ls -lh target/release/cairn` | 20MB 초과 | 통과 |

`target/release/cairn --version`은 `cairn 0.2.0`을 출력하고 종료 코드 0으로 끝난다.

## PR-02 ~ PR-09 측정 요약 (2026-12-27, macOS arm64, Rust 1.99.1)

| PR | 지표 | 측정값 | 실패 기준 | 판정 |
| --- | --- | --- | --- | --- |
| PR-02 | 1,000노드 맵 재빌드 | 95.07ms | 500ms | 통과 |
| PR-02 | 패치 검증/적용 | 39.78ms | 50ms | 통과 |
| PR-03 | 1,000노드 전체 재색인 | 558.21ms | 2,000ms | 통과 |
| PR-03 | 복합 검색 P95 | 18.96ms | 50ms | 통과 |
| PR-04 | 구조화 커밋 | 91.16ms | 300ms | 통과 |
| PR-04 | 로컬 bare sync | 222.41ms | 1,000ms | 통과 |
| PR-05 | 취소 후 자식 종료 | 11.20ms | 500ms | 통과 |
| PR-06 | CLI 콜드 검색 median (500노드) | 18.27ms | 250ms | 통과 |
| PR-06 | CLI 콜드 검색 P95 | 19.94ms | 250ms | 통과 |
| PR-07 | 릴리스 바이너리 크기 | 7.83MB | 45MB | 통과 |
| PR-07 | GET /api/map P95 (1,000노드) | 33.06ms | 150ms | 통과 |
| PR-07 | 초기 페이지 로드 | 38.8ms | 500ms | 통과 |
| PR-08 | MCP 기동 후 initialize+tools/list median | 2.97ms | 300ms | 통과 |
| PR-09 | 정원사 유휴 CPU 평균 | 0.040% | 1% | 통과 |
| PR-09 | 정원사 최대 RSS | 4.1MB | 50MB | 통과 |
| PR-09 | 3-Vault 병렬 검색 P95 | 17.37ms (단일 13.10ms, 1.33x) | 2x | 통과 |
