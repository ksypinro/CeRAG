# Architecture decision records

Every technology choice in `implementation-plan.md` Section 5.3 and every open decision D1 to D21 in
`requirement.md` Section 22 gets a record here.

## Process

1. Copy `0000-template.md` to `NNNN-short-title.md` with the next free number.
2. Fill it in with status `Proposed` and open a pull request.
3. The tech lead and the owners of affected crates review it. Accept by changing the status to
   `Accepted` and merging.
4. Records are never deleted. To change a decision, write a new record and mark the old one
   `Superseded by NNNN`.

## Index

| Number | Title | Status |
|---|---|---|
| [0001](0001-record-architecture-decisions.md) | Record architecture decisions | Accepted |
