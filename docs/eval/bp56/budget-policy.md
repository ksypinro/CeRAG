# Learned budget policy (CTX-076)

**Decision: BUILT, NOT ENABLED.** No utilisation data exists to tune from. The default reserves stay in force
for every task class. The mechanism is in place, so a tuned policy is a reviewed rule-file change, not a code
change.

## What exists

1. **Per-class reserves in the rule file.**
   - `budget.reserves_by_class` sets a task class's reserves, for example
     `reserves_by_class: {T3: {tests: 0.20, usages: 0.10}}`.
   - A category the entry leaves out keeps the global value.
   - A class whose reserves sum to more than 1 is refused when the rules load.
   - `Rules::policy(class)` gives the fitter its class's policy. With no entry, packs are byte-identical to
     BP-55: the golden pack tests pass unchanged.
2. **The tuner.** `cerag_context::tune::tune(records, current, options)` takes one record per pack item:
   task class, category, tokens, and whether the run used it (CTX-052). It writes the
   `reserves_by_class` YAML.
   - A class needs at least 30 packs.
   - Each reserve moves towards the category's share of *used* tokens, weighted by n / (n + 50), so a class
     seen in few packs barely moves.
   - Each category keeps a floor of 0.02. The total stays where it was, so the pooled pass still
     redistributes unused room.
   - The unit test checks that a T3 history with tests used far more than budgeted raises the tests reserve,
     keeps every floor, and keeps the total.

## Why it is not enabled

- **No usable traces.** CTX-052's utilisation report (`cerag_eval utilisation`) works from agent trace
  bundles. This project has none from real runs; the BP-34 fixtures are synthetic.
- **A tuned policy needs its own gate.** It must improve answer-file recall or task success per class on held-out
  runs at the same budget. That needs the same traces.

## To enable

1. Export utilisation records from real runs. This needs a small bridge from `cerag_eval utilisation`'s
   per-item output to `tune::Usage` (task class and category per item). The bridge is not built.
2. Run the tuner, and review the YAML diff it produces.
3. Gate the new rule file on held-out packs.

## Review

Reviewer: \_\_\_\_ Date: \_\_\_\_
