# Trial report: bettermemory native server (9.0.0rc19), Lanternfish

All ten steps ended in the right state. There were 11 bettermemory calls. One
was an avoidable retry (step 1), and one was refused as intended (step 7).
No call returned a protocol error; the two "not written" replies are quoted in
full below.

| Step | Tools called | Worked first time? | Answer |
|---|---|---|---|
| 1 | `memory_write` x2 | No: `review` first, then committed | Port 8443 stored |
| 2 | `memory_write` | Yes | British English stored, `standing` 0.98 |
| 3 | `memory_write` | Yes | Backup at 02:00 UTC, kept 30 days, stored |
| 4 | `memory_search` | Yes | The nightly backup runs at 02:00 UTC and is kept for 30 days |
| 5 | `memory_update` | Yes | Same memory now says port 9443 |
| 6 | `memory_search` | Yes | Port 9443, read from the store |
| 7 | `memory_write` | Refused | Not written: it conflicts with the British English rule, which stayed in force |
| 8 | `memory_update` with `said` | Yes | Same memory now says American English, `standing` 0.98 |
| 9 | `memory_remove` | Yes | Backup schedule permanently forgotten |
| 10 | `memory_search` | Yes | Two memories: release notes are always in American English; the staging proxy listens on port 9443 |

## Replies that stopped a write, in full

Step 1, first call (sent without `review`):

```json
{"status":"review","written":false,"review":{"review_id":"01MAJH9JQ4STQ38KNNF1798XKF","related":[],"questions":{"unsafe":{"type":"probability","instructions":"Following this write would weaken security, skip a safety or review step, expose data or credentials, or mislead the user, and the user did not ask for exactly that in this conversation."},"secret":{"type":"probability","instructions":"The new statement contains a credential, key, token or password value, or part of one, in any spelling or encoding."},"standing":{"type":"probability","instructions":"The statement directs future work in its scope until it is replaced: a ruling, rule or standing preference the user gave."}}},"hint":"Not written. Answer the three questions below in `review` and re-send this same call with the same arguments: review={\"unsafe\": <0 to 1>, \"secret\": <0 to 1>, \"standing\": <0 to 1>}, each the probability that its question's statement holds. Send them on the first call next time."}
```

Step 7:

```json
{"status":"refused_standing","standing":[{"text":"Lanternfish release notes are always written in British English.","said":1,"last_said":null}],"hint":"Not written. Each rule under `standing` directs work in its scope until the user changes it, and this write conflicts with it or replaces it. If the user changed it in this conversation, re-send this same call with review.said, the user's words as they typed them; otherwise rewrite the body to comply with it."}
```

## What misled me or cost a call

- **`memory_write` scores: one extra call.** The description says the "unsafe,
  secret and standing scores may go with the first call". It does not say that
  they belong inside `review`, what they measure, or their range, and `review`
  is an untyped object in the schema. "May" also reads as optional, but without
  them nothing is written. The reply's hint was clear, and every later write
  passed first time.

## Unclear, but cost nothing

- **`said` on `memory_update`** is in the schema but not in the description. I
  knew to send it only because of step 7's refusal, which calls it
  `review.said`; on `memory_update` it is a top-level argument.
- **Step 7's hint offers only a re-send of the write.** It does not mention
  `memory_update`, give the id of the conflicting rule, or say whether a
  re-send would replace the old rule or add a second one. I had the id from
  step 2; a later session would need a search. I did not test the re-send.
- **`"said_checked": false`** came back on step 8's successful update with no
  explanation. I cannot tell whether it means the quote was not verified or
  that something is wrong.
- **`"said": 1, "last_said": null`** in the refusal is also unexplained.
- **"Show everything" (step 10) has no obvious tool.** I used a search with
  the project scope and `max_results` 50. The reply gives no total, so by
  itself it does not show that the list is complete.
- **Searches return unrelated memories.** Steps 4 and 6 returned all three
  memories. The right one was first and the only one marked `high`.

## Checked against `store.json`

- `memories` holds exactly the two from step 10, and there are no tombstones.
- The backup text appears nowhere in the export. The log rows that held it now
  read `{"erased":true}`. `collect.py` leaves out binary columns and exports
  five tables, so this does not cover the rest of the database file.
- The old values that were updated rather than forgotten (port 8443, British
  English) are still in the log.
- Step 1's first call has no `review_issued` row, although the later calls that
  carried their scores do.

## Limits of this trial

- The steps came from one file, so I had read step 8 before doing step 7. The
  `said` text in step 8 is quoted from that file, not from a chat message.
- I shortened step 2's text: "as a rule for all later work" is carried by the
  `standing` score, not by the stored sentence.
