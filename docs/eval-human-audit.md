# 사람 인용 감사 가이드

이 문서는 Cairn이 생성한 노드·답변·gaps를 사람이 블라인드로 검토하는 절차다. 자동 검증과 별개로, 실제 사용 문서에서 인용이 주장을 의미적으로 뒷받침하는지 측정한다.

## 1. 표본 준비

- 실제 개인 또는 업무 한국어 문서 50건을 감사 전용 Vault에 넣는다. 개인정보는 로컬에만 두고 감사 번들에는 식별자를 붙여 익명화한다. 원문 코퍼스와 감사 결과 CSV는 저장소에 커밋하지 않는다.
- 모델·어댑터·커밋 해시를 고정한다. 예: Pi `deepseek/deepseek-v4.1-flash-santa`, 비교용 Ollama `qwen3:8b`.
- 답변 감사용 질문 30~50개를 문서에서 만든다. 한 줄에 질문 하나씩 적은 UTF-8 텍스트 파일(`questions.txt`)이나 JSON 문자열 배열을 쓴다.
- 감사 실행 전 `vault.toml`의 어댑터·모델과 `git rev-parse --short HEAD`를 기록한다. 번들 생성 스크립트가 `manifest.json`에 자동 기록한다.
- 감사자는 1차 1명, 20% 재검토용 2차 1명이 필요하다. 2차 감사자는 1차 결과와 자동 검증을 보지 않는다.

## 2. 한 번에 준비하기

저장소의 CLI와 스크립트로 질문 실행부터 번들·2차 표본 생성까지 한 번에 준비한다.

```bash
python3 scripts/eval-human-audit-prepare.py \
  --vault /path/to/audit-vault \
  --questions /path/to/questions.txt \
  --output /path/to/audit-run \
  --cairn-bin /path/to/cairn \
  --nodes 100 \
  --seed 20261227
```

이 스크립트가 하는 일:

1. 질문마다 `cairn --vault ... ask "<질문>" --json`을 실행해 `answers/qNNN.json`으로 저장한다. 이미 유효한 JSON이 있으면 건너뛰므로 중단 후 재실행할 수 있다.
2. `bundle/`에 감사 번들과 `auto-verification.json`을 만든다.
3. `bundle/second-review.csv`에 20% 블라인드 재검토 표본을 만든다.
4. `REVIEWER-START-HERE.md`, `run-manifest.json`, `logs/`를 만든다.

질문 실행을 이미 마쳤다면 `--questions` 대신 `--answers-dir /path/to/ask-json`을 넘겨 번들만 만들 수 있다. 질문이 30개 미만이거나 노드 파일이 50개 미만이면 경고를 출력한다.

`bundle/`에 생성되는 파일:

- `nodes-audit.csv`: 무작위 표본 노드의 주장과 출처 발췌
- `answers-audit.csv`: 답변 문장별 인용 배지·출처 발췌
- `gaps-audit.csv`: 답변별 `gaps` 검토표
- `second-review.csv`: 1차 결과를 제거한 20% 블라인드 재검토표
- `auto-verification.json`: 자동 검증 결과. **1차 감사 전에는 열지 않는다**
- `manifest.json`: 표본 수, 시드, 모델, 어댑터, 보관함 커밋

## 3. 채점 코드

`review_support`에는 다음 중 하나를 적는다. `review_citation`과 `review_language`는 `yes`, `partial`, `no`를 쓴다.

- `supported`: 제공된 출처 발췌가 주장을 직접 뒷받침한다.
- `partial`: 일부만 지지하거나 표현이 과장됐다.
- `unsupported`: 출처에 없거나 근거가 부족하다.
- `contradicted`: 출처와 반대다.
- `unclear`: 출처가 모호해 판단할 수 없다.

`reviewer`에는 감사자 ID를, `note`에는 오류 위치나 이유를 적는다. `gaps-audit.csv`에는 `review_gap_precision`(`yes`/`partial`/`no`), `review_missing_gaps`(`none`/`minor`/`major`), `note`를 적는다.

## 4. 블라인드 검토 절차

1. 1차 감사자가 `nodes-audit.csv`, `answers-audit.csv`, `gaps-audit.csv`를 채운다. `auto-verification.json`은 마지막까지 열지 않는다.
2. 2차 감사자가 1차 CSV와 자동 검증을 보지 않고 `second-review.csv`만 채운다.
3. 두 감사가 끝나면 요약 스크립트로 1차 지표와 2차 일치율·Cohen's kappa를 계산한다.
4. 그다음 1차 감사자가 `auto-verification.json`과 비교해 자동 검증이 놓친 `unsupported`·`contradicted`를 분류한다.
5. 불합격 항목은 원인별로 분류한다. 인용 위치 오류, 의미 과장, 원문에 없는 내용, 언어 불일치, gaps 누락 등.

## 5. 집계

```bash
python3 scripts/eval-audit-summary.py --bundle /path/to/audit-run/bundle
```

출력에는 다음이 포함된다.

- 노드·답변의 주장 지지율과 분포
- 노드·답변 각각의 인용 정확도(`review_citation` yes 비율)
- 노드·답변·전체 한국어 정확도
- `gaps` precision(`yes` 비율)과 명백한 누락 없음(`none` 비율)
- `second-review.csv`가 채워진 경우 2차 감사자 지지 판정 일치율, 인용/언어 일치율, 지지 판정 Cohen's kappa

## 6. 합격·불합격 기준

- 컴파일 수용률 85% 이상, 기각 기준 70% 미만
- 수용 노드의 주장 지지율 90% 이상, 기각 기준 80% 미만
- 답변 문장 인용 정확도 90% 이상
- `gaps` precision 85% 이상, 명백한 미확인 주장 누락 10% 이하
- 한국어 출력 정확도 95% 이상
- 제2 감사자 일치도 Cohen's kappa 0.7 이상

표본과 모델 버전, 감사자 수, 불일치 사례를 `docs/eval-pilot.md`에 기록한다. 재감사는 새 시드와 새 표본으로 한다.

## 7. 바로 쓰는 감사 키트

이 저장소와 별도로 `~/Desktop/cairn-human-audit-kit/`에 같은 스크립트 사본, 빈 CSV 템플릿, 질문 템플릿, 체크리스트를 준비했다. 실제 문서와 결과 CSV는 키트나 저장소에 넣지 않고 로컬 실행 폴더에만 둔다.
