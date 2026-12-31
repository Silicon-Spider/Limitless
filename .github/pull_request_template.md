<!-- What changes, and why? If it is meant to make the engine stronger: why should it? -->


### Effect on play

<!--
Run `limitless bench` before and after, or take the numbers from the checks of
this pull request. If they are equal, the engine still searches the same tree and
no test is needed, unless the change is about time management or greater depths.
CI compares the second number with the real one.
-->

Bench before:
Bench:

<!--
If the numbers differ: the result of a test (docs/TESTING.md), pasted from the
summary of the SPRT workflow or from report.txt of the run. Mention tests that
failed, too.
-->

```
```

### Checklist

- [ ] `scripts/check.sh` passes
- [ ] A change of play has passed a test whose bounds were chosen before it began
- [ ] Rules, bug fixes and new terms have tests
- [ ] Nothing was copied from other engines or from the website (docs/PROVENANCE.md)
