# Rules for Corra's code

- Build every feature for every harness. What a harness can't do is recorded in its `HarnessInfo`; nothing outside its
  own files checks which harness a thread runs. Add what the feature does to `scripts/dev/agents/abilities.ts`, and run
  `scripts/agents` until every harness passes.
- GitHub runs the tests, not the push. After a push, wait for its CI run to pass before you call the work done, and fix
  what fails first. `docs/development.md` has the command.
- Stored data moves forward through a migration in the same change; no code reads an old shape of data, settings or
  messages.
