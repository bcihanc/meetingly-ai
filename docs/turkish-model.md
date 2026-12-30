---
title: What a real model makes of the app's requests in Turkish, measured
created: 2026-12-29
updated: 2026-12-30
---

# What a real model makes of the app's requests in Turkish, measured

Measured on 2026-12-30 with an open-weights model with 35 billion parameters, on a server of our own that answers one request at a time. "Before" is the code as it was (3359b22), "after" is the code with the changes below. The model thinks before it answers, and the app sends the same settings to every model that it does not know. The older numbers of a second model, with 95 billion parameters, are at the [end](#a-second-model).

One person wrote the meetings, the lists of what is true, the prompts and the judgement, and changed the prompts with these same three meetings in view. So the numbers show what a change did here, and not how good a report on another meeting is.

## Numbers

| Part | How often | Before | After |
|---|---|---|---|
| **Report**: decisions found | 3 meetings, 3 times | 42 of 45 | 43 of 45 |
| Tasks found | | 82 of 90 | 85 of 90 |
| Tasks of somebody, with the right owner | | 73 of 74 | 73 of 73 |
| Tasks that nobody has taken on, found | | 8 | 12 |
| Places that lead to the right lines | | 122 of 124 | 128 of 128 |
| How far into the meeting the key points on the page reach (median) | | 41% | 86% |
| Decisions and tasks that are wrong, or that somebody only wondered about | | 3 of 186 | 4 of 190 |
| Words in another alphabet, texts | | 1 of 525 | 2 of 497 |
| Sentences that call the user "You" | | 0 | 1 |
| Seconds (median, longest) | | 14, 25 | 18, 23 |
| **Report on a chat** in which nothing is decided: "decisions", "tasks" | 6 calls, 3 times | 52, 73 | 37, 45 |
| Sentences that call somebody "You" or "Them" | | 21 | 9 |
| **Mail**: decisions and tasks of the report that it leaves out | the same 9 reports, twice | 15 of 256 | 1 of 256 |
| Words (median, longest) | | 190, 212 | 302, 377 |
| **Automatic answers**: runs without a mistake | 23 scenarios, 3 times | 63 of 69 | 62 of 69 |
| The same, model does not think | | 62 of 69 | 60 of 69 |
| Answers with an English "Not in your notes" | | 2 of 54 | 0 of 55 |
| The same, model does not think | | 33 of 47 | 0 of 47 |
| **Questions** about meetings with the right answer | 12 questions, 3 times | 35 of 36 | 36 of 36 |
| **Suggestions** without a question mark | 48 requests, 192 questions | 32 | 20 |
| **Practice**: replies that can be read aloud | 9 | 9 | 9 |

What got worse, or did not get better:

- **The three tasks more are tasks without an owner.** Of those that somebody has taken on, the report finds 73, and 74 before.
- **A report takes 4 seconds longer**, because the model thinks more about it (3,800 tokens and not 1,700, median).
- **A mail is half as long again.** The first version of the change asked for 120 words whatever the report had. Its mails had 180 words and left out 30 of the 256 decisions and tasks, twice as many as before. So a mail about more than eight points may now have ten words more for each.
- **Automatic answers are not better**, with thinking or without. One and two runs of 69 are no difference (see [Method and limits](#method-and-limits)). Asked once more, it was 62 of 69 again.
- **The longest wait for the first word was 16.6 s** in the run after the change, and 3.2 s before. The likely cause: for two minutes of that run another measurement asked the same server for reports, and it answers one request at a time. The next run had the server for itself, and its longest was 3.0 s. The user would wait like that when a report is written during the next call.
- **In a private report at 4096 tokens** more tasks have the wrong owner, 15 of 78 and not 6 of 77.

"Wrong" are a price of 180 lira for 190, twice the weekend of March 21 and 22 for the 20th and 21st, and a task that nobody took on. The other three are remarks that the new reports make into a point, such as "the text of the advertisement should perhaps be changed". The app puts a question mark behind the source of a point when the words of the two do not go together. It stood on none of these points, right or wrong, so here it has warned of nothing.

## Private meetings

A server cuts the reply off when the context is used up. The tasks stand in the second half of a report, so they are the first to be missing. The page, the PDF and the mail draft say that such a report is not complete, and it does not take the place of a whole one.

Three meetings of 17 to 23 minutes, on a server that really stops there:

| Context, thinking | Reports | Tasks found | Decisions | Right owner | Cut off | Seconds (median) |
|---|---|---|---|---|---|---|
| 8192, thinks | 6 | 14 → **37** of 60 | 8 → 26 of 30 | 13 of 13 → 32 of 34 | 6 → 4 | 9 → 25 |
| 8192, `off` | 6 | 29 → **48** of 60 | 21 → 30 of 30 | 25 of 25 → 37 of 40 | 2 → 0 | 5 → 12 |
| 4096, `off` | 12 | 85 → **90** of 120 | 52 → 52 of 60 | 71 of 77 → 63 of 78 | 0 → 0 | 7 → 8 |

The version before this one divided the call into parts of uneven length, and gave a call with a calendar event longer notes at 8192. It found 40, 47 and 99 tasks and 27, 28 and 49 decisions, so that is how much these numbers vary. Three more of each with the code as it is now: 15 of 30 tasks at 8192 with thinking (one of three cut off), 25 of 30 without, and 23 of 30 at 4096.

A call of 57 minutes, with 6,743 words (the three meetings as one), three times each, with the version before this one. "Words" are those that reach the last request, which asks for the report:

| Context, thinking | | Words | Tasks found | Decisions | Right owner | Cut off | Seconds (median) |
|---|---|---|---|---|---|---|---|
| 4096, `off` | before | 1,000 | 0 of 90 | 0 of 45 | | 3 | 13 |
| | after | 360 to 530 | **40** of 90 | 25 of 45 | 31 of 37 | 1 | 25 |
| 8192, thinks | after | 1,100 | 2 of 90 | 23 of 45 | 2 of 2 | 3 | 49 |
| 8192, `off` | after | 900 | **59** of 90 | 32 of 45 | 45 of 52 | 0 | 17 |
| 16384, thinks or not | before | 6,743 | no report | | | | 0 |
| 16384, thinks | after | 2,100 | **68** of 90 | 44 of 45 | 61 of 62 | 1 | 68 |
| 16384, `off` | after | 1,860 | **61** of 90 | 34 of 45 | 53 of 57 | 0 | 27 |
| 32768, thinks | before | 6,743, whole | 30 of 90 | 27 of 45 | 27 of 27 | 0 | 32 |
| | after | 6,743, whole | **77** of 90 | 44 of 45 | 67 of 68 | 0 | 36 |

- **Which model for which call:** without thinking, an hour at 8192 tokens is as good as at 16384. A model that thinks needs 16,000 tokens for a call of 20 minutes, where request and reply together took up to 16,200, and 32,000 for an hour.
- Before, the request for the report alone took 16,795 tokens, so at 16384 the hour had no report. At 32768 the app kept 12 tasks, whatever the model had written.
- **How long the notes are.** A call that does not fit whole becomes notes on every ten minutes, and the report is made from those. They get a quarter of the room, and a third below 8192 tokens. With more the tasks get lost: a report with thinking has no room left for them, and without thinking the model leaves more of them out. For the decisions no length was the best:

| Notes on ten minutes of the hour at 16384 | Tasks, thinks | Tasks, `off` | Decisions, thinks and `off` | Cut off |
|---|---|---|---|---|
| up to 510 words, as many as fit | 34 of 90 | 55 of 90 | 42, 41 of 45 | 2 of 6 |
| up to 450 | 51 | 59 | 41, 40 | 3 of 6 |
| up to 320, as it is now | 68 | 61 | 44, 34 | 1 of 6 |
| up to 300 | 79 | 64 | 32, 39 | 0 of 6 |

- **At 4096 an hour needs notes on the notes.** Notes that fit at once would have 60 words for ten minutes. The model wrote more, and none of three reports came. Notes on notes lose owners: at 4096 they also gave a task to somebody who was only spoken of. So they are made only when each part would get less than 100 words, or when the notes are much too long.
- **A model that writes more than it may** gets its report all the same. This one was made to write too much, at 4096 without thinking, on the three meetings twice. The notes went into the request as they were, or were made once more in half the words:

| Times the words | | Tasks found | Decisions | Cut off |
|---|---|---|---|---|
| 1.5 | as they were | 46 of 60 | 28 of 30 | 3 of 6 |
| | once more | 45 | 25 | 0 |
| 2 | as they were | 45 | 28 | 4 |
| | once more | 38 | 27 | 2 |
| 2.6 | as they were | **23** | 24 | 4 |
| | once more | 37 | 26 | 5 |

- So the notes go along as they are up to the middle between what they should have and what the request holds, and beyond that they are made once more. When that does not make them shorter, points are left out evenly over the call, and the report says that it is not complete.
- This model takes one token for 2.6 to 3.0 characters of a request in Turkish, and the app estimates 3. The second model takes one for 3.1 or more.

## Time

The median and the longest request:

| | As the server does it | `low` | `off` |
|---|---|---|---|
| Report | 18 s, 23 s | 12 s, 22 s | 5 s, 7 s |
| First word of an automatic answer | 1.1 s, 3.0 s | 0.6 s, 2.7 s | 0.1 s, 0.2 s |
| Suggestions (2026-12-29) | 4.8 s, 8.9 s | 2.7 s, 9.8 s | 1.1 s, 1.6 s |
| Tokens of thinking for a report | 3,800, 6,300 | 2,500, 5,000 | 0 |

## Without thinking

`reasoning_effort` is `off` or `low` in the request. The app sends neither. The code is the one after the changes:

| | As the server does it | `low` | `off` |
|---|---|---|---|
| Automatic answers, runs without a mistake | 62 of 69 | 63 of 69 | 60 of 69 |
| Runs with a question left unanswered | 0 | 1 | 5 |
| Report: decisions found | 43 of 45 | 28 of 30 | 28 of 30 |
| Report: tasks found | 85 of 90 | 58 of 60 | **44 of 60** |
| Tasks with the right owner | 73 of 73 | 50 of 50 | 37 of 40 |

- **During a call** thinking costs this model a second. Without it questions stay unanswered, such as "Bu kararı kim verdi?" or one about the screen. For this model nothing has to be set.
- **For a report** `off` finds three of four tasks. That is still better than a report that is cut off.
- **A slower model needs a setting, and `low` is the one to try.** The [second model](#a-second-model) thought for 28 s about suggestions that the app asks for every 20 s. With `low` this model was as good as with its own default, and faster.

## What was changed

- **Every decision, task, next step and open question stays.** The app kept the first 12 points of a list, and the model has written up to 14 tasks for one meeting. The last ones were gone without a word.
- **The request asks for ten key points at most.** The model wrote 16 to 25 in the order of the meeting, and the app kept the first 12, so the second half of a meeting had none.
- **The request says what a task and a decision are**: promised or asked for, and settled. A task that nobody has taken on is one, too.
- **"You", "Them" and "Speaker 2" stand only in front of a task.** The page, the PDF, the search, the reminders, the title and the answers about meetings write "Konuşmacı 2" also in the middle of a sentence, when the meeting has such a voice.
- **A private report has a quarter of the context to itself, and half when it is made from notes** and the model may think. Before, a transcript could take all of it but 1,500 tokens.
- **Notes are made on ten minutes at a time**, and not on as much as fits into a request. Forty minutes had 300 words before, and now they have four times as many, when there is room.
- **A private report comes however much the model writes.** This one writes a little more than it may. In a version in between, notes at 4096 were too long by a few words, and 2 of 12 reports did not come. No smaller model was tried.
- **A mail has every decision and every task that is somebody's**, in short, whole sentences. The second model squeezed its sentences into a limit until they broke.
- **A reply that was cut off says so**, and what a model writes to itself in front of an answer (`<think>`) is taken out for every endpoint. The server measured here separates it by itself, so the numbers do not show that.
- **The rule on missing facts has the words of the answer's language** ("Notlarınızda yok:"), and of no other. The model copies what is quoted, whatever the request says about languages. With the English words alone it wrote them in Turkish answers. With the Turkish and the German ones beside them it wrote those in 16 of 18 English answers, without thinking. Now it is 0 of 18, and 17 have the English ones.

A sentence in the request for automatic answers that a question by name to somebody else needs no answer was tried and taken back: this model was right in 35 of 36 runs without it and in 35 of 36 with it.

## What the model does wrong

- **It slips into another language for a word**: "Bildirim çift gelmesinin原因u", "fıkra/şaka格式", "üç dört kişiye indirəcək". Letters of another alphabet stand in 58 of 1,851 replies, with and without thinking.
- **It still finds decisions in a chat**: plans for a holiday, or that the talk moved on to the next subject.
- **It answers "Cuma bitiyor, tamam mı?"** as if a promise was asked for, every time. Somebody at the table would perhaps say "tamam" as well.
- **It gets a number wrong that was said in an unusual way.** "Yirmi yirmi bir Mart" became March 21 and 22 in one report of nine, before and after, and in the mail on it. "Ayın sekizi", said on December 22, has become "8 Aralık".
- **It calls the user "the seller" in notes**, and then a task of the user has no owner. That is most of the wrong owners at 4096.
- **It asks two questions in one** in a practice, 3 of 9 times.
- **It promises things in the user's name** in automatic answers ("Evet, demoyu bu hafta yapabiliriz"). The request asks for a confident reply.
- **A decision to leave something open** stands under the decisions, one in each report.
- Small mistakes in words and endings: "konuşduk", "kararlaşıldı", "halledacağım".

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

- **Three made-up meetings** in `app/scripts/turkish-model`: a customer's pilot (17 minutes), a release with a speaker whom nobody knows (17), an office move and its budget with two of them (23). They have mistakes of speech recognition on purpose. At the end of each file stands what was decided, who took on what, what else is true, and what must not be claimed.
- **One person did all of it**: the meetings, the lists, the prompts, the script that counts, and the reading. The prompts were changed until these three meetings came out well. Nobody has measured a fourth one that was not looked at before.
- **Six recorded calls**, all of them chats: `rec01` to `rec06` of [Real-TurnTurk](https://huggingface.co/datasets/tugrulbayrak/Real-TurnTurk) (Apache 2.0). They are not in the repository.
- **`score.py` counts by the beginnings of words**, such as "bursa" or "%90/yüzde doksan". A decision that a report turns round is not found, and is counted by itself, when it says so in the words that the lists name. `test_score.py` holds that with a right report, a reversed one, an empty one and one with a foreign task. An older version of the script gave a reversed report full marks, so the numbers of 2026-12-29 are gone from this page.
- **It cannot see every wrong point, so a person has to read the replies.** Somebody else turned 16 decisions round in words of their own, and it took 10 of them for right, such as "Kozyatağı elendi, Maslak’taki ofis tutulacak". Tasks have no opposites in the lists at all. It also refused 2 of 12 right ones. The points that matched were not read in the nine reports, so a reversed one among them would not have been noticed.
- **What matches nothing was read without knowing which code had written it** (`--unmatched`), for the nine reports before and the nine after. What was right in other words went into the lists afterwards, for both. A wrong detail in a point that matches is seen only when the lists name it. All mails after the change were read.
- "Really stops" means that a proxy ended the reply when request and reply together had so many tokens. Without that the server goes on, and the app looks better than it is.
- **The numbers vary.** With small changes of the request the simulator gave 62 to 65 of 69. A difference of two or three proves nothing. In suggestions a question mark was missing in 0 of 192 on one day and in 32 on the next, with the same code.
- Nothing was heard or spoken. How a transcript of real sound changes the picture is not measured.

## How to measure again

Between the app and the server stands a proxy. It adds the key from a file, writes down every request, and can make the context smaller or the thinking shorter. In `app/`:

```bash
export UPSTREAM_BASE_URL=<https://…/v1> UPSTREAM_KEY_FILE=<file> MODEL_NAME=<model>
python3 scripts/turkish-model/proxy.py 8901 /tmp/requests &                                       # as the server does it
MODEL_EFFORT=off python3 scripts/turkish-model/proxy.py 8902 /tmp/requests &                      # without thinking
MODEL_WINDOW=8192 MODEL_EFFORT=off python3 scripts/turkish-model/proxy.py 8903 /tmp/requests &    # and a small server
```

In `app/src-tauri/`, with everything that comes back in `MODEL_OUT`. The word behind the port is a name for `score.py`:

```bash
ask() { cargo test --lib -- --ignored --exact model_tests::$1 --nocapture; }
export MODEL_NAME=<model> MODEL_PARALLEL=1 MODEL_OUT=/tmp/model MODEL_URL=http://127.0.0.1:8901/reports/v1
ask reports; ask mails; ask questions          # the last two need the reports. The others are suggestions and practice
MODEL_CONTEXT=8192 MODEL_OUT=/tmp/private MODEL_URL=http://127.0.0.1:8903/private/v1 ask reports
MODEL_JOIN=1 MODEL_CONTEXT=8192 MODEL_OUT=/tmp/hour MODEL_URL=http://127.0.0.1:8903/hour/v1 ask reports
UPSTREAM_BASE_URL=http://127.0.0.1:8901/answers/v1 UPSTREAM_API_KEY=none SIM_MODEL=<model> SIM_PARALLEL=1 cargo run -- --chat-sim ../scripts/chat-sim-tr.json 3
```

The English questions are the set `en`: `--chat-sim ../scripts/chat-sim-tr.json 3 1200 en`. For the chats, `python3 scripts/turkish-model/chats.py <folder of the data set> /tmp/chats` writes the files, and `MODEL_MEETINGS=/tmp/chats` reads them. `MODEL_RUNS` is how often (3).

```bash
python3 scripts/turkish-model/score.py /tmp/model          # --show prints every text, --unmatched what no fact matches
python3 scripts/turkish-model/score.py /tmp/requests       # times, cut replies, words for a missing fact
python3 scripts/turkish-model/test_score.py                # after a change of the script or of a list
```

Several versions of the code: build each once with `cargo test --lib --no-run` and keep the program from `target/debug/deps`.
