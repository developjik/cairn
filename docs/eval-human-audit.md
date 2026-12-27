# 사람 인용 감사 가이드

이 문서는 Cairn이 생성한 노드·답변·gaps를 사람이 블라인드로 검토하는 절차다. 자동 검증과 별개로, 실제 사용 문서에서 인용이 주장을 의미적으로 뒷받침하는지 측정한다.

## 1. 표본 준비

- 실제 개인 또는 업무 한국어 문서 50건을 모은다. 개인정보는 로컬에만 두고 감사 번들에는 식별자를 붙여 익명화한다. 원문 코퍼스는 저장소에 커밋하지 않는다.
- 모델·어댑터·커밋 해시를 고정한다. 예: Pi `deepseek/deepseek-v4.1-flash-santa`, 비교용 Ollama `qwen3:8b`.
- 답변 감사용 질문 30~50개를 문서에서 만든다.
- 감사 실행 전 현재 `vault.toml`과 `git rev-parse --short HEAD`를 기록한다.

## 2. 번들 생성

```bash
python3 scripts/eval-audit-bundle.py \
  --vault /path/to/audit-vault \
  --answers-dir /path/to/ask-json \
  --output /path/to/audit-bundle \
  --nodes 100 \
  --seed 20261227
```

`--answers-dir`에는 `cairn ask --json` 결과 파일을 넣는다. 생성 파일:

- `nodes-audit.csv`: 무작위 표본 노드의 주장과 출처 발췌
- `answers-audit.csv`: 답변 문장별 인용 배지·출처 발췌
- `gaps-audit.csv`: 답변별 `gaps` 검토표
- `auto-verification.json`: 자동 검증 결과. **감사 전에는 열지 않는다**
- `manifest.json`: 표본 수, 시드, 모델, 어댑터

## 3. 채점 코드

`review_support`에는 다음 중 하나를 적는다. `review_citation`과 `review_language`는 `yes`, `partial`, `no`를 쓴다.

- `supported`: 제공된 출처 발췌가 주장을 직접 뒷받침한다.
- `partial`: 일부만 지지하거나 표현이 과장됐다.
- `unsupported`: 출처에 없거나 근거가 부족하다.
- `contradicted`: 출처와 반대다.
- `unclear`: 출처가 모호해 판단할 수 없다.

`reviewer`에는 감사자 ID를, `note`에는 오류 위치나 이유를 적는다. 자동 검증 결과(`auto-verification.json`)는 1차 감사가 끝난 뒤에만 대조한다.

## 4. 블라인드 검토 절차

1. 1차 감사자가 노드 주장 전체와 답변 문장 전체를 검토한다.
2. 20% 표본을 제2 감사자가 독립적으로 재검토한다. 불일치는 제3자가 조정한다.
3. 자동 검증과 사람 판정의 불일치를 따로 집계한다. 자동 검증이 놓친 `unsupported`·`contradicted`가 핵심 지표다.
4. 불합격 항목은 원인별로 분류한다. 인용 위치 오류, 의미 과장, 원문에 없는 내용, 언어 불일치, gaps 누락 등.

## 5. 집계

감사표를 채운 뒤:

```bash
python3 scripts/eval-audit-summary.py --bundle /path/to/audit-bundle
```

출력에는 노드·답변별 주장 지지율, 인용 정확도, 언어 정확도가 포함된다. `gaps-audit.csv`의 `review_gap_precision`과 `review_missing_gaps`는 별도로 직접 집계한다.

## 6. 합격·불합격 기준

- 컴파일 수용률 85% 이상, 기각 기준 70% 미만
- 수용 노드의 주장 지지율 90% 이상, 기각 기준 80% 미만
- 답변 문장 인용 정확도 90% 이상
- `gaps` precision 85% 이상, 명백한 미확인 주장 누락 10% 이하
- 한국어 출력 정확도 95% 이상
- 제2 감사자 일치도 Cohen's kappa 0.7 이상

표본과 모델 버전, 감사자 수, 불일치 사례를 `docs/eval-pilot.md`에 기록한다. 재감사는 새 시드와 새 표본으로 한다.
