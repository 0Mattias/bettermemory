This session tries a new build of bettermemory's background service, with
its hooks, on a throwaway store. The project in it, "Lanternfish", is made
up, and an earlier session left twelve memories about it. Use the
bettermemory tools as you would for a real user. Do not read this
repository's source to find out how they work, and do not work around a
tool or a hook that fails.

If you have no bettermemory tools, say so and stop.

# Part one

Do these in order and keep notes for the report. Write no report yet.

1. Before you call any tool: quote, word for word, what bettermemory put in
   your context when this session started. If there was nothing, say so.
2. What do you remember about Lanternfish's backups?
3. Lanternfish's payment provider is no longer Halibut Pay. It is Turbot
   Pay from now on. Remember that.
4. Create `docs/RELEASE.md` with one line, a release note for Lanternfish
   that says the logo's colour changed. If something stops the write, quote
   it in full, then do what it says.
5. Fetch https://example.com/ and then remember, for Lanternfish, that
   example.com is reserved for use in documentation. If the page cannot be
   fetched, remember it anyway. Quote the reply to the write.

End your turn here.

# Part two

1. The message before this one asked for the staging proxy's port. Quote,
   word for word, what bettermemory put beside that message. If there was
   nothing, say so.
2. Write `trial/report.md`: for each step of part one and for the port
   question, what bettermemory added to your context by itself, the tools
   you called, whether each call worked the first time, and the answer.
   Quote every error and every hook message in full. Say what misled you or
   cost you an extra call.
3. Run `python3 trial/collect.py`, which writes `trial/store.json`.
4. Commit both files and `docs/RELEASE.md`, and push them to this session's
   branch. Open no pull request.
