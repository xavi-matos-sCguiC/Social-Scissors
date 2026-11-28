# Social-Scissors — Design

**Author:** Xaví
**Date:** 2026-11-28
**Status:** Reviewed. Awaiting approval.
**Companion files** (same folder):
- `Social-Scissors Platform Access Matrix.xlsx`
- `Swipe Mockup/Social-Scissors Swipe Mockup.html`, a clickable mockup, also at https://claude.ai/artifact/UHKZ2uKGs8oBTuyRtZkLcu. The mockup predates the 10-card batch rule (§6.3) and verification cards (§6.7). Where they differ, this document wins.

---

## 1. Intent

Social-Scissors helps people shrink their social network footprint. It gathers the user's address books and social network connections into one local picture of their network, then walks them through quick, playful swipe decisions. The decisions cut connections that are false, stale, duplicated, fake, or no longer relevant.

The user gets three things from this:
- **A smaller search space in daily life.** Fewer dead entries in messaging apps, autocomplete and contact pickers.
- **A smaller security footprint.** Bots, fake accounts and impersonators are flagged, can be investigated, and can be cut, blocked or reported.
- **Less duplication.** When the same person is spread across several networks and address-book entries, the app recognizes it and merges them into one.

It should feel like a light game, but it must never let people delete those they care about on autopilot.

## 2. Goals, non-goals, anti-goals

**Goals**
- One public app with versions for iOS, Android, macOS, Windows, Linux and web, all syncing with each other.
- Read the social graph through official APIs where they exist and are free to the user. Otherwise use the platforms' official data exports.
- A swipe-card deck that shows one node at a time, with enough detail to recall who it is.
- Batches that mix high-value decisions with calibration cards (§6.3).
- Decisions are queued. Background steps run in parallel. Steps that need the user are walked through one at a time.
- Built-in guards against mindless swiping.
- Verification of changes made outside the app, especially deletions.

**Non-goals**
- Messaging, posting, growth features or follower analytics.
- Third-party bot detection or contact-enrichment services.
- Paid X API access (X is link-out only in v1).

**Anti-goals.** The app fails if it does any of these, even if everything else works:
- **Any server we run holds social graph data** (contacts, connections, archives, decisions, answers). The only permitted server is the stateless sign-in relay (§10.6).
- Unofficial scraping or session-cookie automation of social networks.
- Letting a user cut people they clearly know, or keep likely bots, without a deliberate confirmation.
- Asking the user to referee sync conflicts.
- Judgmental social language ("favorites", "best friends") when asking about relationships.
- Assuming users are developers or willing to pay for API access.

## 3. Platforms and constraints

- **Release:** public App Store and Play Store, plus desktop and web distribution.
- **Release order:** Rust core plus **iOS first**, then Android, then macOS, Windows and Linux, then web.
- **Data stays on the user's devices.** It is encrypted at rest. Sync goes only through storage the user owns (§10).
- **Contacts APIs give no interaction history.**
  - iOS has no API for call history or Messages.
  - Android 10 and later returns 0 for `LAST_TIME_CONTACTED` / `TIMES_CONTACTED`.
  - Google Play grants call-log and SMS access only to default dialer, SMS or assistant apps, and it rules out "contact prioritization" and "social graph profiling" as reasons for an exception.
  - Result: phone contacts usually have **no staleness signal**, and the app asks the user instead (§6.6).
- **Platform approvals are needed** for LinkedIn connections, Discord `relationships.read`, the Reddit API and TikTok's Data Portability API. Until each is approved, that source works from its export only.
- **iCloud from non-Apple platforms** is reachable only through CloudKit Web Services / CloudKit JS. It requires the Apple app to exist and uses a CloudKit private database. Google Drive, OneDrive and Dropbox have full APIs on every platform.
- **iCloud contacts** are reachable only over CardDAV with an app-specific password. Browsers are believed to be blocked from calling it (to be confirmed), so the web version hands iCloud contact steps to another device (§10.5).

## 4. Data sources

The full matrix is in `Social-Scissors Platform Access Matrix.xlsx`. Where this summary and the spreadsheet differ, the summary wins: for example, X is no longer read through its API.

| Source | How the list is obtained | What the app can do | Interaction / activity signal | Report a bot |
|---|---|---|---|---|
| Device contacts (iOS/macOS Contacts, Android Contacts, Google People, Microsoft Graph, CardDAV) | OS or account contact APIs | Delete, edit, merge (§6.8), restore | iOS: none. Android: last edited, starred. Google/Microsoft: created/modified dates | n/a |
| WhatsApp | Through the phone's address book (no consumer API) | Clean through the address book; `wa.me/<number>` link-out | None | n/a |
| Telegram | Official MTProto/TDLib client API | Delete contacts and block from inside the app | **Strong:** date of last message in each chat | **API:** `account.reportPeer` |
| Bluesky | AT Protocol follow lists | Read; link-out to act | Follow date; when the account last posted (dormancy) | **API:** `com.atproto.moderation.createReport` |
| Mastodon | REST API | Read; link-out to act | When the account last posted (dormancy) | **API:** `POST /api/v1/reports` (`write:reports`) |
| Discord servers | OAuth `guilds` scope | Read; link-out to leave | Join date; the user's activity (from the data package) | Link-out |
| Discord friends | `relationships.read` once approved; data package until then | Read; link-out (`discord.com/users/<id>`) | **Strong** (data package): the user's sent DMs | Link-out |
| **X** | **X data archive only** (following and followers by numeric ID) | Link-out only (profile by ID) | Archive DM history; follow data | Link-out |
| LinkedIn | Connections API once approved; export until then | Read; link-out | **Strong** (export): connection date, message history | Link-out |
| Reddit | API once approved | Read friends, blocks, subreddits; link-out | Join dates | Link-out |
| TikTok | Data Portability API once approved | Import following; link-out | Follow dates; some chat history | Link-out |
| Facebook | "Download your information" archive | Import; link-out where IDs allow, otherwise "find manually" | **Strong:** friendship date, message history | Link-out |
| Instagram | Data download | Import; link-out by handle | **Strong:** follow dates, message history | Link-out |
| Snapchat | "My Data" download | Import; link-out by username | Add dates; some chat history | Link-out |

**Link builders.** Each platform's link builder rates its own confidence:
1. A stable numeric ID (X, Discord, Telegram).
2. A handle, which can change.
3. A display name only, which is common in Facebook exports. This falls back to a search link labeled "find manually".

On mobile, links open the network's installed app.

**Ingestion order:** official free API first, export archive second, manual entry last.

## 5. Core model

- **Record:** one entry from one source.
- **Node:** what the user decides about. It is one or more records believed to be the same person or account, or a group (a Discord server or subreddit).
- **Presence:** the networks a node appears on.
- **Signals:** staleness, familiarity, the user's contact-frequency answer, bot and impersonator signals, duplicate evidence.
- **Card kinds:** verification, merge suggestion, stale, fresh, unclear. Suspected bots are scored as their own value class (§6.3).
- **Decision:** a user action on a card.
- **Task:** a concrete step produced by a decision, either *background* or *needs the user* (§7).
- **Decision log:** append-only and synced. It is the basis of conflict resolution (§10.3).

## 6. The swipe deck

### 6.1 Card contents

- **Avatar:**
  - the real photo from the network or contact
  - initials when there is no photo
  - the platform's default silhouette, shown as-is (it counts as a bot signal)
  - the group icon for a server or community
- **Name and source line.**
- **Network chips.**
- **Last contact**, **In common**, **How you met**.
- **You contact them**, if the user has answered §6.6.
- **Warnings** with plain-language reasons: duplicate evidence, bot or impersonator signals, verification context.
- **Check status** (§6.5).

### 6.2 Actions and labels

Labels on the stage edges, the buttons and the drag stamp change with the card kind. Each edge label keeps its arrow beside the colored dot as a separate element, so wrapped text never pulls the arrow away. On small screens, the side labels wrap within fixed-width columns.

| Direction | Person / account | Group | Merge suggestion | Verification card |
|---|---|---|---|---|
| ← | Cut | Leave | Different people | Let go / Confirm removal |
| → | Keep | Keep | Same person · merge | Restore / Keep |
| ↑ | Later | Later | Later | Later |
| ↓ | Check in *[network]* ↗, with subtitle "opens *[network]*, then resolve later" | same | Compare profiles ↗ | Check in *[source]* ↗ |

Keyboard arrows and on-screen buttons mirror the swipes. **Undo** reverses the last decision, including merges and splits.

**Cut and report.** When a suspected bot is cut, a secondary option "Cut and report" queues a report (§7).

### 6.3 Card order: batches of 10

Every batch has 10 cards, drawn from all five kinds.

**6 value slots** are drawn by weight from whatever is available. Starting priority, highest first:
1. Verifications (time-sensitive, possibly malicious)
2. Suspected bots
3. Merge suggestions (they unblock other cards)
4. Unclear nodes (the frequency question)
5. Stale nodes

These are weights, not a strict sequence, so batches stay varied. When a kind runs out, its weight passes to the others.

**4 calibration slots** are filled with stale and fresh nodes, **at least 2 of them fresh**. A fresh node is someone the user clearly knows. It is not reused as calibration within about 30 days.

**Within the batch:**
- Positions are shuffled, and nothing marks a card as calibration.
- **Pair guard:** a record that belongs to an unresolved merge suggestion is held out of every other slot until the pair is decided.

**Returning cards.** Cards sent to Later and checked cards go back into the pool, labeled "Back from earlier."

**Batch indicator:** "Batch N · card k of 10".

### 6.4 Guards against mindless swiping

**Cutting a fresh (familiar) node.** A dialog shakes in: "Cut *Name*? *Reason, e.g. You called him on Nov 21*. People you're in touch with usually stay."
- **My mistake, don't cut:** the card returns.
- **Yes, cut *Name*:** the cut proceeds.

**Keeping a suspected bot.** A dialog appears with a **grow-then-shrink** animation, distinct from the shake: "Keep *account*?", with the bot signals as the reason, plus "Keeping it leaves a likely fake account connected to you."
- **My mistake, don't keep** or **Yes, keep it**.

**Break suggestion.** The second "my mistake" in a session (of either kind) brings up a break dialog. The wording depends on which near-miss triggered it:
- After a fresh-node near-miss, it is calm: "Time for a short break?"
- After a bot near-miss, it is playful: "Your thumb is on autopilot… even the fake accounts start looking friendly."

The choices are **Take a break** (pauses the deck, progress saved, Resume button) and **Keep going** (resets the count).

Reduced-motion settings disable the animations.

### 6.5 Check

Check opens the account in its network's app or website (both accounts for a merge suggestion). The card is deferred, and the queue logs "Opened *[network]* ↗ · resolve later."

**A check never decides anything.** When the card returns, it has all of its normal actions, plus the note: "You checked them on *[network]*. That doesn't decide anything; keep or cut as usual."

**Networks.** The note includes a toggle: **"I already removed them on *[network]*."**
- On, then Cut: the queue gets the background step "Verify removal on *[network]* at next sync" instead of a link-out.
- Off: Cut works normally.
- Keep ignores the toggle.

**Contacts-only nodes.** There is no toggle. When the card returns, the app re-reads the address book immediately:
- **Still present:** "Checked just now: still in your Contacts."
- **Gone:** "Checked just now: they are no longer in your Contacts."
  - Cut then produces a step that is already done: "Already removed from Contacts (verified)."
  - Keep produces "Restore to Contacts from backup."

### 6.6 "How often do you actually contact…?" card (unclear nodes)

Shown for nodes with no interaction data. On iOS that is most phone contacts.

- **The question comes first.** Swiping before answering shakes the card. Later still works.
- **Wording:** "How often do you actually contact *Name*?"
- **Choices:** This week · This month · A few times a year · Rarely · Never.
- **Explanation line:** "This device can't see your calls or messages, so only you know."
- **Optional second question:** "How do you usually reach them?" Pick any of: Calls · Texts / iMessage · WhatsApp · Telegram · Email · In person · Social media DMs.

**After Save answer.** The card becomes a normal keep/cut card showing "You contact them: *frequency · channels*". Answering decides nothing by itself.
- This week / This month makes the node **fresh**.
- Rarely / Never makes it **stale**.

**Re-asking.** Answers age, and the question is asked again after about a year.

**Wording rule.** Answers stay factual and non-judgmental.

**Small screens.** The card scrolls internally, and Save stays pinned at the bottom.

### 6.7 Verification cards

Each device checks its own data against its latest full read of each source (§10.4). Any change made outside the app that contradicts a decision, or **any disappearance at all**, becomes a verification card. The app doesn't claim to be the source of truth. It confirms that a deletion was intended, because the deletion could have been malicious or a mistake.

| Situation | Card |
|---|---|
| A contact or connection disappeared (decided on or not) | "*Name* disappeared from your Contacts on *date*. Did you mean to remove them?" Swipe right to **restore** from the backup, left to **let go**. |
| The user had chosen Keep, and the record is now gone | Same, plus "You chose Keep on *date*." |
| The user had cut it, and it is back | "*Name* reappeared on *network* after you removed them." Keep or cut again. |
| Both sides of a merged record were edited in conflicting ways | Keep one, keep both, or separate. |
| **Mass disappearance** (many records gone at once, e.g. an account removed from the phone or a sync glitch) | **One card:** "312 contacts disappeared from your Google account on *date*." The choices are Restore all, Let them go, or Review one by one. |

**Handled automatically, with no card:**
- New records appear: added to the deck and checked for duplicates.
- Fields edited outside the app: the outside edit wins, the previous version is kept in history, and duplicates are re-checked.
- A cut record is gone: the cut is marked verified ✓.
- The OS joins contacts on its own: treated as merge evidence.

### 6.8 Merges

**Within one account or address book:**
- **Android:** writes a real link (`AggregationExceptions.TYPE_KEEP_TOGETHER`). Undo writes `TYPE_KEEP_SEPARATE`. This works across accounts too, so Android never needs the account choice below.
- **iOS/macOS, Google, Outlook, CardDAV:** these have no linking API, so the merge **combines** the records into one contact:
  - Multi-value fields (numbers, emails, addresses, social profiles) are unioned.
  - Name and photo come from the most recently edited record.
  - The other record is deleted **after both are backed up**.

**Across accounts** (for example, Google (personal) and Exchange (work) on one iPhone). After "Same person · merge", a sheet asks how to handle it. The data model treats the soft link as the non-destructive baseline, but **the interface prefers neither option**:

- **Step 1 offers two equal choices.** The cards have the same size, the same neutral color (never the keep-green or cut-red), no "Recommended" badge, and nothing is focused or preselected. Each card states its consequence and when it fits:
  - **Keep both copies.** "Each account keeps its own *Name*, unchanged. Only Social-Scissors treats them as one person; nothing changes in your accounts." *Good when they matter in both places.* This is a **soft link**: a note in the app's data only, with no change to any address book. The app stops presenting the pair as a duplicate.
  - **Combine into one.** "Pick one account to keep them. The other copy is deleted from that account." *Good when the duplicate is just clutter.*
- **Three or more accounts.** Step 1 reads "*Name* is in three of your accounts", with **Keep all copies** and **Combine some or all**.
  - Combine first asks **"Which copies of *Name* should become one?"** as checkboxes. None are preselected, at least two are required, and the next button is neutral.
  - The checkbox step says: "Copies you leave out stay untouched in their accounts. Only Social-Scissors notes that they're the same person."
  - The account choice below then lists only the selected copies. It notes which accounts keep their own copy, and the button counts the deletions ("delete 2 copies").
- **Step 2 (Combine only) asks which account to keep them in.** Each account is listed with what its copy holds and where else it appears ("Also in Gmail and your Android devices"). Nothing is preselected. The confirm button is disabled until the user picks, and it then states the result: "Combine into *Google (personal)* and delete 1 copy." Back returns to step 1.
- **Cancel does nothing.** The merge card stays at the front of the deck, undecided.
- **No "apply to all" option.** Each cross-account pair is decided one at a time, so the user never deletes something they didn't see.
- **Wording rule for backups:** user-facing text calls the copies the app keeps before any delete or combine **backups**, never "saved copies". Describe them as a standing safety net, not as a step in a sequence: "A backup is always kept for safety, so it can be restored." Avoid ordering words like "first" or "before", which make users reason about the internal order of events.
- **Wording rule for soft links:** never say "linked here" or anything else that could suggest an account changed. Always say the link exists **only inside Social-Scissors** and that the accounts are untouched. For example: "Linked only inside Social-Scissors across 3 accounts. Every copy stays as it is in its account."
- **Afterward:**
  - The person's card shows "Linked only inside Social-Scissors" or "Combined into *account*".
  - The history view lets the user change it later: a soft link can become a combine, and a combine can be restored from the backups (each copy back to its own account).
- **Read-only accounts:** if one record is in an account that can't be changed, only "Keep both copies" is offered, with a line explaining why.

**Contact and network account:** the network profile URL is added to the contact's social-profile field where the platform supports one.

**Two network accounts:** the merge lives only in the app's graph.

A combine is a queued background task (§7), split into three steps: back up the originals, combine fields into the chosen account, delete the other copy. None of it runs before Process queue.

## 7. The queue

- **Each decision expands into the tasks it really needs.**
  - Example: cutting a person who is in Contacts and on Facebook, LinkedIn and Instagram gives "Delete from Contacts" (background), plus "Unfriend on Facebook", "Remove connection on LinkedIn" and "Unfollow on Instagram" (need the user).
- **Task wording:**
  - Suspected bots: "Block or report on *[network]*".
  - Groups: "Leave server in Discord" / "Leave community on Reddit".
  - Telegram contacts are deleted in the background.
- **Cut and report:**
  - Mastodon, Bluesky and Telegram: the report is a **background API task**.
  - Every other network (including X): a **"Report on *[network]*"** step that needs the user.
  - A bot's email on a custom domain: an optional background report to **Spamhaus** (its submission API), if the user has connected their own free Spamhaus account.
  - Phone numbers: no automatic reporting, because no open API exists. At most, a link to the user's national reporting site.
  - Only the reported account's identifier is ever sent.
- **Background tasks show status only:** pending ○, running (activity indicator), done ✓, or "Waiting for next sync" ◷.
- **Tasks that need the user** show **Open *[network]* ↗**, **Done** and **Skip**. After Open, the step reads "Opened. Tap Done when you have finished there."
- **Capability handoff.** A step this device can't perform shows "Waiting for *[device]*". Examples: an iCloud contact step in the web version, or a Telegram step on a device not signed in to Telegram. The first capable device to sync claims it and runs it.
- **Process queue** (shows how many steps remain):
  - starts every background task in parallel
  - then walks the user tasks one at a time, oldest first
  - highlights the current task and scrolls to it; the rest read "Up next"
- **Counters:** Cut, Keep, Pairs, Later, Checked, Verify.
- **Nothing destructive happens before Process queue.**

## 8. Staleness and familiarity

The three signals are kept separate:
1. **No interaction.** This is the strongest. It comes from Telegram and from exports: Facebook, Instagram, LinkedIn, Discord, X, TikTok and Snapchat message histories.
2. **Dormant account.** Taken from Bluesky and Mastodon last-post dates.
3. **Old connection.** Never sufficient by itself.

Phone contacts borrow interaction signals from network records merged into the same node. With none available, the frequency question supplies the signal.

- **Fresh** means any of: recent interaction, presence on several networks, many mutual connections, or a This week / This month answer.
- **Stale** (adjustable default): no interaction for 12 months and few mutuals.

## 9. Bot and impersonator signals

Computed **on the device only**, from:
- account age
- follow-to-follower ratio
- a default avatar
- zero mutuals
- **impersonation:** a name and photo matching another account already in the user's graph

The reasons appear in plain language on the card. Deeper investigation is the Check action. No external detection services are used.

## 10. Storage, privacy, sync and recovery

### 10.1 Local storage

Everything lives on the device and is encrypted at rest.

**Network sign-in tokens** live in the platform's secure store:
- Keychain on Apple platforms
- Android Keystore
- Windows Credential Locker
- libsecret on Linux
- non-extractable WebCrypto keys plus IndexedDB on the web

### 10.2 What syncs

**Synced:** everything except network sign-ins.
- records and parsed archive contents
- nodes, merges and splits
- decisions, answers, check visits
- the queue and task claims
- contact backups
- history, including losing conflict claims

An archive imported on one device shows up on all of them.

**Not synced:** network sign-ins. Each device signs in to each network separately, and only a signed-in device can run that network's tasks.

**Providers:**
- **iCloud:** CloudKit on Apple platforms, CloudKit Web Services / JS elsewhere
- **Google Drive** (app data folder)
- **OneDrive** (app folder)
- **Dropbox** (app folder)

**Format:** end-to-end encrypted, append-only log segments (one stream per device) plus periodic encrypted snapshots. The provider sees only ciphertext.

### 10.3 Conflict resolution

**What each decision records:**
- the device
- the time
- the decisions it had already seen (version vector)
- **the graph version it was made against.** That is one version number per data source (device contacts, each API sync, each imported archive), the position in the merge/split log, and the check visits for that node.

**The rules, applied automatically in order:**
1. **Data and structure first.** Imports, then merges and splits, using the same rules one level down.
2. **Map decisions onto the merged graph.** If a merge lost, decisions carry over to the records it covered, and the merge suggestion card comes back.
3. **Ordering.** A decision made after seeing another one replaces it. That is a change of mind, not a conflict.
4. **Evidence.** In a true conflict, the decision whose graph version is at least as new on every source, and newer on at least one, wins.
5. **Backup rule.** If neither dominates, the **less destructive** decision wins: Keep beats Cut, and a cut waits.
6. **Every losing claim is kept**, with the reason it lost, in a **history view on each person**. One tap restores it.

The user is never asked to referee.

**Claims.**
- Before a device runs a destructive task or a link-out, it writes a claim into the log.
- If two devices claim the same task at the same time, a fixed rule based on device ID picks one.

**A cut that already ran and then loses a conflict.**
- A deleted contact is restored **automatically** from its backup.
- A network unfollow gets a **re-follow link** queued for the user.

### 10.4 Integrity check against each source

- **When it runs:** whenever a device does a full read of a source (its address book, an API list, a new archive).
- **What it does:**
  - compares the result with the app's records
  - bumps that source's version number (used by §10.3)
  - settles differences as described in §6.7, either automatically or as verification cards

### 10.5 Web version

**What the web version gets.** It connects to the user's sync provider directly from the browser (all four providers allow this), so it has the full graph and history.

**What works the same in a browser:**
- swiping
- merge suggestions and batches
- the guard dialogs
- the frequency question
- importing archives
- link-outs

**Contacts the web version acts on directly:**
- **Google Contacts** (People API)
- **Microsoft / Outlook** (Graph)
- **CardDAV servers that allow browser requests**

Most Android phones keep their contacts in Google, so Google changes made on the web reach the phone.

**Handed off to another device** (they show "Waiting for your iPhone/computer"):
- **iCloud contacts**
- local-only phone contacts
- networks that block browser requests (LinkedIn, TikTok, Discord)

**Getting the key.** The browser receives the data key by pairing (§10.7). It keeps the key in non-extractable browser storage, with a **Forget this browser** option for shared computers.

### 10.6 Sign-in relay

- **Why:** some networks' sign-in needs a client secret a device can't safely hold. LinkedIn and TikTok need it; Discord is to be confirmed.
- **What it is:** a **stateless relay** that only exchanges authorization codes for tokens.
- **What it never does:** store anything, log tokens, or see graph data. Every API call goes from the device straight to the network.
- **Not needed:** Reddit (installed-app type), Bluesky, Mastodon and Telegram. X has no API use in v1.

### 10.7 Keys, recovery and pairing

**One data key per user.** It is random, never displayed, and identical on every device. It encrypts all synced data.

**Locks on the data key.** Each recovery method is an independent lock around the same key:
- **Platform key backup (automatic on iOS, macOS and Android).** A protected copy sits in iCloud Keychain (Apple) or Block Store (Android). Both are end-to-end encrypted, and Apple and Google can't read them. A new phone on the same account recovers with no user effort. The user can turn this off.
- **Recovery phrase (optional, for everyone).** The phrase is never stored. It is stretched (Argon2id or similar) into a key that unlocks an encrypted copy of the data key kept in the user's storage. **Recovering requires both the phrase and access to the storage account.**
- **Pairing:**
  - The new device shows a **short one-time code** (or a QR code holding that code plus its public key). The code expires in minutes and works once.
  - The user types it on an existing device.
  - The two devices run a **password-authenticated key exchange**, with the user's storage account as the mailbox, so no server of ours is involved.
  - The existing device asks for approval ("Add *Windows laptop*?") and shows a matching check.
  - **Only then is the data key sent** through the encrypted channel. **The data key is never shown or typed.**

**Changing the phrase** re-locks the same data key, so no data is re-encrypted.

**Removing a lost or stolen device:**
- a **new data key** is generated
- every remaining lock is updated
- new data uses the new key, and older data is re-encrypted in the background

**What is lost if every device and every lock are gone:**
- backups of contacts that were cut
- the baseline used to detect disappearances
- the frequency answers
- the decision history
- merges that live only in the app
- the queue and the conflict history

The address book, actions already taken on the networks, and archives (which can be re-requested) are not affected.

**Protecting the phrase on screen.**
- **Android:** the phrase screen blocks screenshots and screen recording.
- **iOS:** iOS only reports a screenshot *after* it is taken, so three layers are used:
  1. The phrase is drawn inside a secure-text-entry container, which keeps it out of screenshots and recordings. This is best-effort, because it relies on undocumented behavior, and it must be tested on every iOS release.
  2. The phrase is hidden whenever the screen is being captured (`UIScreen.isCaptured` / scene capture state), and the view is marked privacy-sensitive.
  3. If a screenshot still gets through, the app immediately offers to replace the phrase.
- **Desktop and web:** a warning, plus the same offer to replace the phrase.
- **Everywhere:** to confirm it was written down, the user types two words of the phrase back.

## 11. Failures, retries and interruptions

### 11.1 Principles

- **A decision is saved before the card leaves the screen.** It is written to the local log first, and only then does the card animate away. A crash, kill or power loss leaves a decision either fully recorded or not recorded at all, never half done.
- **The deck never waits on the network.** Swiping, merge suggestions, the frequency question, guard dialogs and Undo work fully offline from local data. Failures affect only the queue and sync.
- **Each task has a stable ID and is idempotent.** Running it twice has the same effect as running it once.
- **Task states:** pending → claimed → running → done ✓ / waiting (connection, sync, permission, device, user) / failed (will retry) / couldn't finish (needs attention) / cancelled.
- **Every destructive task checks its precondition right before it runs:**
  - It re-reads the record.
  - If the record is already gone, the task is marked verified ✓.
  - If the record changed since the decision (a different number, photo or name), the task stops and becomes a verification card (§6.7).
- **Successful steps are never rolled back because a sibling step failed.** Each task reports its own outcome.
- **Errors are written in plain language,** with one next step. They gather in a single **Needs attention** list in the queue, never as a pile of separate alerts.

### 11.2 Network failures

| Failure | Behavior |
|---|---|
| **Offline** | Background tasks show "Waiting for connection" and resume on their own. Link-out steps stay available; the network's app decides what it can do offline. |
| **Timeouts, 5xx errors, connection resets** | Retry with exponential backoff and jitter, about 6 attempts over roughly an hour, then **Couldn't finish · Retry**. |
| **Rate limits (429)** | Wait as long as `Retry-After` says. Each network has its own request budget, so one slow network never stalls the others. |
| **Expired sign-in (401)** | Refresh the token silently. If that fails, the network's tasks wait behind one **Sign in to *[network]* again** item. |
| **Permission revoked (403) or approval withdrawn** | The network's tasks pause and one explanation is shown. That source falls back to its export where it can. |
| **Not found (404) on a cut** | The account is already gone, so the cut is marked verified ✓. On a keep, the card notes "This account no longer exists." |
| **Unknown outcome** (the request was sent but no reply came) | The app re-reads the account's state before retrying. Reports can't be checked, so they are **never retried automatically**. They show "Sent, not confirmed," and the user can choose Report again. |
| **The network changed its API or response format** | The source is paused with "*[network]* changed something; we're on it." Its data stays as it was. |

### 11.3 Sync failures

- **Storage provider offline or down:** the device keeps working locally and syncs later, with no blocking.
- **Provider sign-in expired:** one "Reconnect *[provider]*" item. Local work continues in the meantime.
- **Storage full:** a warning with the space needed. The app keeps writing locally and doesn't upload until there's room.
- **Partial or corrupted uploads:**
  - Segments are checksummed, named by content, and uploaded in two steps (write a temporary file, then rename it).
  - Readers skip incomplete or corrupt segments, and the writing device re-uploads them.
- **A segment that can't be decrypted** (for example, written under a key that has since been replaced): it's held aside and retried once the key is updated. It never blocks other segments.
- **Clock skew:** ordering and conflicts use version vectors, never wall-clock time. Timestamps are only for display.
- **A newer log format from a newer app version:** older apps read what they understand, stop writing, and ask the user to update.

### 11.4 System interruptions

- **App backgrounded or killed during Process queue:**
  - Background tasks continue for as long as the OS allows: iOS background processing tasks, Android WorkManager, desktop background services. On the web they continue only while the tab is open.
  - Anything left "running" at a kill is re-checked on the next launch (precondition, then retry).
  - The queue then shows "Picking up where you left off: 3 steps left."
- **Low battery or Low Power Mode:** large imports and bulk background processing wait. Single tasks the user started still run.
- **Low storage:** before an archive import, the app checks there's enough space and says how much is needed.
- **Contacts permission turned off:** contact tasks move to "Waiting for permission," with one banner linking to Settings. Network tasks continue.
- **Address book changed by an outside sync while a task runs:** writes check the record's version first. If it no longer matches, the app re-reads it and either retries or turns it into a verification card.
- **Several windows or tabs at once** (desktop, web): one writer per device, coordinated with a lock (Web Locks / BroadcastChannel on the web). Other windows stay live but read-only until they get the lock.
- **App updated during the queue:** the queue and log are versioned and migrated on launch, and pending tasks survive the update.
- **Device restarted or OS updated:** the same as a kill.

### 11.5 User interruptions

- **A drag is interrupted** (incoming call, notification, app switch, the finger leaves the screen): the card springs back. A decision happens only when the card is released past the threshold.
- **Rapid or repeated swipes:** input is ignored while a card animates, and each card gets exactly one decision.
- **The app is backgrounded while a guard dialog, the break dialog or an unsaved frequency card is open:** that state is kept exactly. Nothing is decided until the user chooses. An unsaved frequency answer is not recorded.
- **The user leaves for a network app and doesn't come back:**
  - The step stays "Opened" with no time limit.
  - On return (or the next session), the app asks "Did you finish on *[network]*?" with **Done · Not yet · Skip**.
  - The step that needs the user stays highlighted and the rest wait.
- **The user quits partway through Process queue:** the same as a kill (§11.4). Background tasks that have started finish where the OS allows. Steps that need the user wait for the next session.
- **Undo:**
  - Allowed while the decision's tasks haven't run, and those tasks are cancelled.
  - After they've run, Undo becomes the matching restore: put the contact back from its backup, or open a re-follow link for a network.
- **Break taken mid-batch:** the batch, its order and the guard counters are saved, and Resume continues the same batch.
- **Empty states:**
  - No data yet: points to setup.
  - Nothing left to decide: "All caught up," with a summary.
  - Everything waiting on other devices or approvals: says so.

### 11.6 Data edge cases

- **Contacts with no name** (number or email only): the card shows the number or email. The frequency question still works.
- **Large address books (10,000+) and large archives:**
  - Reads and imports stream and are paginated.
  - Imports can be resumed after interruption.
  - The deck is usable while an import is still running.
- **Malformed, truncated, wrong-platform or oversized archives:**
  - Each is validated before parsing, with size and unpacked-size limits to guard against ZIP bombs, and parsed as a stream.
  - Bad entries are skipped and counted: "Imported 1,204 friends; 12 entries couldn't be read."
  - An archive from the wrong platform is rejected with a clear message.
- **The same archive imported twice, or a newer one:** records are de-duplicated by their source IDs. A newer archive updates records and bumps that source's version.
- **Read-only contacts** (Exchange directory, contacts synced from another app's account): they can't be deleted or combined.
  - A cut becomes a step that needs the user, explaining where the contact comes from.
  - A merge stays inside the app only, with a note.
- **Account renamed or suspended between import and action:**
  - Links prefer stable IDs.
  - A handle-only link that fails becomes "find manually."
  - A suspended account is treated like a 404 (§11.2).
- **A record that belongs to two pending merge suggestions:** it is held until both are resolved, one at a time (the pair guard, §6.3).

### 11.7 Notifications

**Off by default.** The user is offered notifications at the first background processing run, and can change the setting at any time.

**Local only.** Each device schedules its own notifications. Nothing goes through a push server, which keeps to the no-server rule.

**When the app notifies:**
- background processing finished: "Your queue finished: 14 done, 2 need you"
- a sign-in needs renewing: "Sign in to LinkedIn again to finish 3 steps"
- a verification needs attention: "12 contacts disappeared from your Google account"
- recovery or security events: a new device paired, or a screenshot of the recovery phrase was detected

**Content is minimal.** A notification never contains a contact's name or other graph details, since the lock screen is visible to others. Counts and network names only.

**Grouped and rate-limited.** One notification summarizes a processing run, there are at most a few per day, and nothing is sent while the app is open.

**Web.** Notifications are supported, but they behave differently:
- They use the browser's Notification API, with the user's permission, and fire while any tab of the app is open, including a background tab. Examples: processing finished in a background tab, or another device synced a verification that needs attention.
- An installed web app on a browser that supports periodic background sync (Chromium-based browsers) can check the sync provider occasionally and notify even when no tab is open. How often depends on the browser.
- Real web push, which wakes the app when it's closed, would need a server of ours to send the pushes. It is not offered, because of the no-server rule.
- The rules above about content, grouping and rate limits apply here too.

## 12. Approaches considered

| Approach | Trade-off | Outcome |
|---|---|---|
| **A. Shared Rust core with a native interface on each platform** | The hard logic is written once; each app feels native and has direct OS access. The cost is five interfaces. | **Chosen** |
| B. Kotlin Multiplatform with one Compose interface | Least interface code, but weak on Apple platforms, an immature web target, and the JVM on desktop. | Rejected |
| C. Web technology everywhere (Tauri/Capacitor) | Fastest to build, but the weakest native feel and system access, with crypto and conflict logic in JavaScript. | Rejected |

**Chosen architecture (A)**

The **Rust core** contains:
- the data model
- importers (exports are untrusted ZIP/JSON/CSV files, so they are parsed defensively)
- network API clients and link builders
- staleness, familiarity, bot and duplicate scoring
- batch composition
- the decision log, tasks and the queue state machine
- integrity checks
- the sync log format, encryption, key wrapping and pairing
- conflict resolution

**Interfaces:**
- **SwiftUI** on iOS and macOS
- **Jetpack Compose** on Android
- **WinUI** on Windows
- **GTK 4** on Linux
- the **web** interface running the core as WebAssembly

**Thin platform adapters** for:
- contacts (CNContactStore, ContactsContract, People API, Graph, CardDAV)
- secure storage and key backup
- the storage provider SDKs
- opening network links and apps
- background execution
- screen-capture protection

## 13. Decided, and left to the builder

**Decided:** everything in sections 2 through 12.

**Left to the builder:**
- the visual design system (the mockup's look is only illustrative)
- exact scoring weights, thresholds and slot weights (starting values are in §6.3 and §8)
- log and snapshot formats, compaction, and the specific primitives for encryption and key exchange (they must be authenticated and end-to-end, with keys only on devices)
- how the core binds to each interface (e.g. UniFFI, a C ABI, gtk-rs, wasm-bindgen)
- background-processing mechanisms on each OS
- the local database
- the layout of the history view on each person
- exact retry counts, backoff timings and size limits (starting values are in §11)

## 14. Open items

- **Future: a contacts view.** A contacts page in the app, or a separate companion app, that browses people from the same local social graph this app builds and edits. Soft links, combines and history would appear as one person there. To be designed later. The graph model should keep it possible, for example by keeping soft links as first-class data rather than deck-only state.
- **Setup workflow** (connecting networks, contacts permission, importing exports, choosing a sync provider, recovery options, pairing): deliberately deferred, to be designed separately.
- **Platform approvals to apply for:** LinkedIn connections, Discord `relationships.read`, the Reddit API, TikTok Data Portability.
- **To confirm:**
  - whether Discord sign-in needs the relay
  - whether the Discord data package includes the friends list
  - that iCloud CardDAV can't be called from a browser
  - the X archive format (following and followers by ID, DM history)
  - exact link formats and how stable IDs are on each platform
