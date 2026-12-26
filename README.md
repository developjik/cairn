# Knowledge Studio

임베딩과 벡터 데이터베이스 없이 동작하는 vectorless AI 지식 관리 시스템입니다. 로컬 폴더나 Git 저장소 위에 AI가 컴파일하고 유지보수하는 지식 저장소(Vault)를 구축하며, Rust 단일 바이너리 `ks`로 실행합니다.

전체 기술 명세는 [아키텍처 설계](docs/architecture.md), 단계별 실행 계획은 [구현 계획](docs/plan.md)을 참고하세요.

이 저장소의 초기 파도책방 데스크톱 프로토타입은 `archive/bookstore-prototype` 태그에 보존되어 있습니다.

## 빌드와 실행

Rust 1.99.1(edition 2024)이 필요합니다. `rust-toolchain.toml`이 도구체인을 고정합니다.

```bash
cargo build -p ks-app
target/debug/ks --version
```

## 검증

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p ks-app
```
