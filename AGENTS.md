# Rules for Corra's code

- Build every feature for every harness. What a harness can't do is recorded in its `HarnessInfo`; nothing outside its
  own files checks which harness a thread runs.
- Stored data moves forward through a migration in the same PR as the change; no code reads an old shape of data,
  settings or messages.
