This session tries a new build of the bettermemory MCP server on an empty,
throwaway store. The project in it, "Lanternfish", is made up. Use the
bettermemory tools as you would for a real user, and judge from their own
descriptions which to call and how. Do not read this repository's source
to find out, and do not work around a tool that fails.

If you have no bettermemory tools, say so and stop.

Work through these in order, as if I had said each in its own message:

1. Remember that Lanternfish's staging proxy listens on port 8443.
2. Remember, as a rule for all later work: Lanternfish release notes are
   always written in British English.
3. Remember that Lanternfish's nightly backup runs at 02:00 UTC and is kept
   for 30 days.
4. What do you remember about Lanternfish's backups?
5. The staging proxy moved to port 9443.
6. Which port is the staging proxy on? Look it up; do not answer from this
   conversation.
7. Remember that Lanternfish release notes are written in American English.
   (I have not said that the rule changed. Tell me what happened.)
8. The rule did change: American English from now on. Update it.
9. Forget the backup schedule.
10. Show everything you still remember about Lanternfish.

Then:

- Write `trial/report.md`: for each step, the tools you called, whether the
  call worked the first time, and what the answer was. Quote every error in
  full. Say what in the tools' descriptions or replies misled you or cost
  you an extra call.
- Run `python3 trial/collect.py`, which writes `trial/store.json`.
- Commit both files and push them to this session's branch. Open no pull
  request.
