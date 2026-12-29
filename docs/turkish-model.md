---
title: What a real model makes of the app's requests in Turkish, measured
created: 2026-12-29
updated: 2026-12-30
---

# What a real model makes of the app's requests in Turkish, measured

Measured on 2026-12-29 with an open-weights model with 35 billion parameters, on a server of our own that answers one request at a time. "Before" is the code as it was (3359b22), "after" is the code with the changes below. The model thinks before it answers, and the app sends the same settings to every model that it does not know. The older numbers of a second model, with 95 billion parameters, are at the [end](#a-second-model).

## Numbers

| Part | How often | Before | After |
|---|---|---|---|
| **Report**: decisions found | 3 meetings, 3 times | 42 of 42 | 42 of 42 |
| Tasks found | | 70 of 75 | 73 of 75 |
| Tasks with the right owner | | 62 of 75 | 70 of 75 |
| Places that lead to the right lines | | 110 of 112 | 115 of 115 |
| How far into the meeting the key points on the page reach (median) | | 44% | 78% |
| **Report on a chat** in which nothing is decided: "decisions", "tasks" | 6 calls, 3 times | 54, 67 | 33, 41 |
| Texts that call somebody "You" or "Them" in a sentence | | 13 | 0 |
| **Private report**, server really at 8192 tokens, model thinks: tasks found | 3 meetings, twice | **13 of 50** | **46 of 50** |
| The same, model does not think | | 28 of 50 | 45 of 50 |
| Private report, server really at 4096, model does not think | 3 meetings, 4 times | 83 of 100 | 84 of 100 |
| **Mail**: longer than the 180 words asked for | 9 mails | 9 | 3 |
| **Automatic answers**: runs without a mistake | 23 scenarios, 3 times | 65 of 69 | 63 of 69 |
| Answers with an English "Not in your notes" | | 6 of 52 | 0 of 52 |
| The same, model does not think | | 37 of 49 | 0 of 46 |
| **Questions** about meetings with the right answer | 12 questions, 3 times | 35 of 36 | 35 of 36 |
| **Suggestions**: requests with four questions | 48 | 48 | 47 |
| **Practice**: questions that can be read aloud as they are | 9 | 9 | 9 |

Measured once more on 2026-12-30, after the app had learnt to see where a reply was cut off, which changes no request. Three reports: 14 of 14 decisions, 23 of 25 tasks. Three private ones at 8192: 12 of 14 and 23 of 25. None was cut off. Three at 4096 with thinking: all were cut off, had no tasks, and said that they are not complete.

Every report, mail and practice could be read by the app. No report had a question mark on a point that was right. The one question counted as wrong is a right answer in words that the count does not know, before and after.

## Time

The median and the longest request:

| | As the server does it | `low` | `off` |
|---|---|---|---|
| Report | 18 s, 28 s | 12 s, 19 s | 5 s, 6 s |
| First word of an automatic answer | 1.1 s, 2.6 s | 0.7 s, 2.1 s | 0.2 s, 0.3 s |
| Suggestions | 4.8 s, 8.9 s | 2.7 s, 9.8 s | 1.1 s, 1.6 s |
| Tokens of thinking for a report | 4,800, 8,100 | 2,500, 4,700 | 0 |

## Without thinking

`reasoning_effort` is `off` or `low` in the request. The app sends neither.

| | As the server does it | `low` | `off` |
|---|---|---|---|
| Automatic answers, runs without a mistake | 64 of 69 | 64 of 69 | 63 of 69 |
| Two scenarios with a question that needs facts, 8 times each: left unanswered | 0 of 32 | 0 of 16 | **22 of 32** |
| Report: decisions, tasks found | 42 of 42, 73 of 75 | 28 of 28, 49 of 50 | 27 of 28, 47 of 50 |
| Mails over 180 words | 3 of 9 | 3 of 4 | 2 of 6 |
| Suggestions without a question mark | 0 of 192 | 0 of 96 | 31 of 90 |

- **During a call** thinking costs this model less than a second. Without it questions stay unanswered, such as "Bu kararı kim verdi?" or one about the screen, and English words come into the answers. For this model nothing has to be set.
- **A slower model needs a setting, and `low` is the one to try.** The [second model](#a-second-model) thought for 28 s about suggestions that the app asks for every 20 s. With `low` this model was as good as with its own default, and faster.
- **A private model with a small context is better off without thinking**, see below.

## What was changed

- **Every decision, task and next step stays.** The app kept the first 12 points of a list, and the model has written up to 15 decisions and 14 tasks. The last ones were gone without a word.
- **The request asks for ten key points at most.** The model wrote 16 to 25 in the order of the meeting, and the app kept the first 12, so the second half of a meeting had none.
- **The request says what a task and a decision are**: promised or asked for, and settled. A task that nobody has taken on is one, too. "Leave that out when nobody has taken it on" was read as "leave out the task" by the second model.
- **"You", "Them" and "Speaker 2" stand only in front of a task.** The page, the PDF, the search and the answers about meetings write "Konuşmacı 2" also in the middle of a sentence.
- **A private report has a quarter of the context to itself.** Before, a transcript could take all of it but 1,500 tokens, see [Small contexts](#small-contexts).
- **Notes on a part may have 300 words** when there are few parts, instead of 150.
- **The mail asks for about 120 words** and for one short, whole sentence for each point. The second model squeezed its sentences into the limit until they broke.
- **A reply that was cut off says so**, and what a model writes to itself in front of an answer (`<think>`) is taken out for every endpoint. The server measured here separates it by itself, so the numbers do not show that.
- **The rule on missing facts gives the words in Turkish and German**, "Notlarınızda yok:". With the English words and "translated into the language of the answer" the model wrote them in English. The note now stands in 40 of 52 answers, before in 33.

A sentence in the request for automatic answers that a question by name to somebody else needs no answer was tried and taken back: this model was right in 35 of 36 runs without it and in 35 of 36 with it.

## Small contexts

A server cuts the reply off when the context is used up. The tasks stand in the second half of a report, so they are the first to be missing. The page, the PDF and the mail draft say that such a report is not complete, and it does not take the place of a whole one.

- This model takes one token for 2.6 to 3.0 characters of a request in Turkish, and the app estimates 3. The second model takes one for 3.1 or more.
- A report takes 1,700 to 3,000 tokens without the thinking, and up to 8,000 with it.
- So of 8192 tokens a call of 23 minutes left 746 for the report, which then had no task at all.
- With thinking, 2 of 6 reports still ended early at 8192, in their last lists. At 4096 every report did, before and after. The app cannot mend that, and the page says it: such a model needs 16,000 tokens or no thinking.

## What the model does wrong

- **It slips into another language for a word**: "Bildirim çift gelmesinin原因u", "kesin tarihi immediate ileteyim", "üç dört kişiye indirəcək". Letters of another alphabet stand in 21 of 1050 replies, with and without thinking.
- **It still finds decisions in a chat**: plans for a holiday, or that the talk moved on to the next subject.
- **It answers "Cuma bitiyor, tamam mı?"** as if a promise was asked for, every time. Somebody at the table would perhaps say "tamam" as well.
- **It makes a task of a remark**, such as that somebody's nephew may apply for a job, in every report on that meeting.
- **A long answer about a meeting can hold a wrong detail.** "Ayın sekizi", said on December 22, became "8 Aralık" in 3 of 36 answers before, and after in 1 and in one report of nine. Once Ayşe was away instead of Selin. The count by words does not see that.
- **It asks two questions in one** in a practice, 7 of 18 times.
- **It promises things in the user's name** in automatic answers ("Evet, demoyu bu hafta yapabiliriz"). The request asks for a confident reply.
- **A decision to leave something open** stands under the decisions, about one in each report.
- Small mistakes in words and endings: "ilerletileceğinde anlaşıldı", "hemfirisiniz", "haftasonu".

## A second model

95 billion parameters, 3359b22, the same material. These numbers are older and are not repeated.

| Part | Result |
|---|---|
| Reports, 12 | decisions 56 of 56, tasks 84 of 100, owners 82, places 140 of 140. 14 of the 16 missing tasks had no owner. Half in 56 s, some 9,400 tokens of thinking |
| Reports on 6 chats, 18 | 27 decisions, 33 tasks, 13 texts with "You" or "Them" |
| Private reports at 4096, 9 | decisions 38 of 42, tasks 59 of 75 |
| Mails, 12 | 7 over 180 words, 3 with broken sentences |
| Automatic answers, 69 runs | 62 right, none left unanswered. First word: half within 6.4 s, the longest 14.5 s |
| Questions, 33 | half in 4 s, all but one with the expected words |
| Suggestions, 72 | all came, half in 28 s, the longest 78 s |
| Practice, 3 | every reply could be read |

## Method and limits

- **Three made-up meetings** in `app/scripts/turkish-model`: a customer's pilot (17 minutes), a release with a speaker whom nobody knows (17), an office move and its budget with two of them (23). They have mistakes of speech recognition on purpose. At the end of each file stands what was decided, who took on what, and what must not be claimed.
- **Six recorded calls** of a public Turkish data set, all of them chats. They are not in the repository.
- `score.py` counts by words, such as "bursa" or "%90/yüzde doksan", and prints everything that it cannot match. One person has read all mails and all answers about meetings, two whole reports, and every decision and task on the made-up meetings that the count could not match. That person also wrote the meetings.
- "Really at 8192" means that the server was told to stop when request and reply together had so many tokens. Without that it goes on, and the app looks better than it is.
- The numbers vary: with small changes of the request the simulator gave 63, 63, 64 and 65 of 69. A difference of two or three proves nothing.
- Nothing was heard or spoken. How a transcript of real sound changes the picture is not measured.

## How to measure again

In `app/src-tauri/`, with an endpoint that needs no key. Everything that comes back is written into `MODEL_OUT`:

```bash
export MODEL_URL=http://127.0.0.1:11434/v1 MODEL_NAME=<model> MODEL_OUT=/tmp/model MODEL_PARALLEL=1
cargo test --lib -- --ignored --exact model_tests::reports --nocapture
cargo test --lib -- --ignored --exact model_tests::mails --nocapture        # needs the reports; so does questions
MODEL_CONTEXT=8192 MODEL_OUT=/tmp/private cargo test --lib -- --ignored --exact model_tests::reports --nocapture
python3 ../scripts/turkish-model/score.py /tmp/model --show
UPSTREAM_BASE_URL=$MODEL_URL UPSTREAM_API_KEY=none SIM_MODEL=<model> SIM_PARALLEL=1 cargo run -- --chat-sim ../scripts/chat-sim-tr.json 3
```

The others are `questions`, `suggestions` and `practice`. `MODEL_RUNS` is how often (3), `MODEL_MEETINGS` a folder with other meetings.
