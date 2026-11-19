# Code mode (TOOL-061, TOOL-064, SEC-086)

**Decision: the libraries, the socket and the skill ship. CERAG does not execute agent scripts until BP-36's sandbox passes its escape tests.** The SEC-086 exit criterion stays open.

## What was built

- **Libraries generated from the tool schemas** (`cerag codemode generate`):
  - Python: `sdk/py/cerag_codemode.py`, with typed keyword arguments.
  - TypeScript: `sdk/ts/cerag_codemode.ts`, with argument types and enum unions.

  They cover every read tool (all of CERAG's tools are read). Each call returns the tool's envelope, citations and trust labels included. A golden test keeps the files current with the schemas.
- **The read-only tool interface** (`cerag codemode serve --socket PATH`):
  - **Requests:** one JSON line per connection over a Unix socket, at most 1 MiB each.
  - **Access:** the socket is restricted to its owner (mode 0600).
  - **Tools served:** read tools only; anything else is refused with the accepted names.
- **The packaged skill** (`sdk/skill/SKILL.md`, TOOL-064): short instructions and an example script in each language. The example loops over search results and collects their callers' citations.

## Tested

`crates/cerag-cli/tests/codemode.rs` starts the server over an indexed repository and checks:
- a Python script loops over `search`, `open`s a result, and catches a tool error;
- a Node script, run directly from TypeScript, calls `search`;
- citations and trust labels arrive intact;
- an unserved tool and a malformed line are refused.

## Not done

**The sandbox (SEC-086).**
- **Requirements:** scripts run with no network, the socket as their only interface, and CPU, memory and time limits.
- **Output:** capped and trust-labelled like a tool result.
- **Owner:** BP-36's local sandbox, with its escape tests.

Until then the scripts in the tests run as ordinary processes, and no CERAG component runs an agent's script.

**The comparison of scripts against tool calls**, on tokens and task success with a model, was not run.

## Review

- Reviewer: _(to be signed)_
