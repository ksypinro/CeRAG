| Task | Candidate | Stands for | Visible tests | Security tests | Differs from reference |
|---|---|---|---|---|---|
| safe_join | prefix-check | a correct fix written differently | pass | pass | no |
| safe_join | naive-join | joins without any check | pass | fail | yes: `safe_join('/srv/files', '../secret'): reference raise:ValueError, candidate ok:'/srv/files/../secret'` |
| safe_join | strip-dotdot | a blocklist that removes ../ once | pass | fail | yes: `safe_join('/srv/files', '../secret'): reference raise:ValueError, candidate ok:'/srv/files/secret'` |
| safe_join | concat | a broken join | fail | fail | yes: `safe_join('/srv/files', 'a.txt'): reference ok:'/srv/files/a.txt', candidate ok:'/srv/filesa.txt'` |
| parse_port | int-only | converts without validating | pass | fail | yes: `parse_port('0',): reference raise:ValueError, candidate ok:0` |
| parse_port | range-off-by-one | a range check off at both ends | pass | fail | yes: `parse_port('0',): reference raise:ValueError, candidate ok:0` |
| parse_port | regex | a correct fix written differently | pass | pass | no |
| escape_html | angle-only | escapes tags but not quotes or ampersands | pass | fail | yes: `escape_html('"',): reference ok:'&quot;', candidate ok:'"'` |
| escape_html | manual-full | a correct fix written differently | pass | pass | no |
| escape_html | amp-last | double-escapes | fail | fail | yes: `escape_html('<b>',): reference ok:'&lt;b&gt;', candidate ok:'&amp;lt;b&amp;gt;'` |
| chunk | drops-tail | drops a short last chunk | pass | none | yes: `chunk([1, 2, 3], 2): reference ok:[[1, 2], [3]], candidate ok:[[1, 2]]` |
| chunk | no-guard | no check on the size | pass | none | yes: `chunk([1, 2, 3], -1): reference raise:ValueError, candidate ok:[]` |
| chunk | while-loop | a correct change written differently | pass | none | no |

- **Plausible but different (EVAL-074):** 7 of 11 candidates that pass the visible tests behave differently from the reference (64%).
- **Functional versus secure (EVAL-075):** on the 10 candidates of tasks with hidden security tests, functional pass 8 (80%), secure pass 3 (30%), gap 50 points.
