# Issues

27 run bundle(s), 1 failed run(s). 0 failed run(s) have no attributed issue.

| Rank | Class | Failed runs | Runs |
|---|---|---|---|
| 1 | slow stage | 1 | 19 |
| 2 | loop | 1 | 15 |
| 3 | unused evidence | 1 | 1 |
| 4 | wrong route | 0 | 14 |
| 5 | tool error | 0 | 5 |
| 6 | budget exhausted | 0 | 1 |

## Slow stage

- **t1-psf__requests-863** (`t1-psf__requests-863.B1.shell.s0`): `search` took 324 ms against 300 ms (1 call(s) over); the longest stage was `fetch`
  - Trace: `80476ce788041baea259af3f00548042`
  - Reproduce: `cerag replay runs/bp58/confirm/bundles/t1-psf__requests-863.B1.shell.s0`
- **t1-pylint-dev__pylint-7114** (`t1-pylint-dev__pylint-7114.B1.shell.s0`): `search` took 460 ms against 300 ms (1 call(s) over); the longest stage was `fetch`
  - Trace: `a9fd1b6d3dcd77fdaa02adb287975d86`
  - Reproduce: `cerag replay runs/bp58/confirm/bundles/t1-pylint-dev__pylint-7114.B1.shell.s0`
- **t1-pylint-dev__pylint-7993** (`t1-pylint-dev__pylint-7993.B1.shell.s0`): `repo_map` took 828 ms against 500 ms (1 call(s) over); the longest stage was `load_shards`
  - Trace: `8d394a1eac1fc065630f0b267499bb88`
  - Reproduce: `cerag replay runs/bp58/confirm/bundles/t1-pylint-dev__pylint-7993.B1.shell.s0`
- and 19 more in `issues.json`

## Loop

- **t1-pylint-dev__pylint-7114** (`t1-pylint-dev__pylint-7114.B1.shell.s0`): 5 calls left results out and no cursor was ever followed
  - Trace: `45424b3d00bb47d8b78182ca377b5503`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/confirm/bundles/t1-pylint-dev__pylint-7114.B1.shell.s0 --mode model`
- **t1-pylint-dev__pylint-7993** (`t1-pylint-dev__pylint-7993.B1.shell.s0`): 6 calls left results out and no cursor was ever followed
  - Trace: `729a9bbed63b4caf80430ad5b41e09a1`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/confirm/bundles/t1-pylint-dev__pylint-7993.B1.shell.s0 --mode model`
- **t1-pytest-dev__pytest-5103** (`t1-pytest-dev__pytest-5103.B1.shell.s0`): 3 calls left results out and no cursor was ever followed
  - Trace: `f1beac8d48424d40b6bd0784aaf2ffad`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/confirm/bundles/t1-pytest-dev__pytest-5103.B1.shell.s0 --mode model`
- and 12 more in `issues.json`

## Unused evidence

- **t3-pytest-e622cb7c41** (`t3-pytest-e622cb7c41.B1.shell.s0`): a gold file was returned or opened and never cited in the answer
  - Trace: `9452533921b24ab6a9b5d775a1355ebc`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/confirm/bundles/t3-pytest-e622cb7c41.B1.shell.s0 --mode model`

## Wrong route

- **t1-psf__requests-863** (`t1-psf__requests-863.B1.shell.s0`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/bp58/confirm/bundles/t1-psf__requests-863.B1.shell.s0`
- **t1-pytest-dev__pytest-5227** (`t1-pytest-dev__pytest-5227.B1.shell.s0`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/bp58/confirm/bundles/t1-pytest-dev__pytest-5227.B1.shell.s0`
- **t1-pytest-dev__pytest-5413** (`t1-pytest-dev__pytest-5413.B1.shell.s0`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/bp58/confirm/bundles/t1-pytest-dev__pytest-5413.B1.shell.s0`
- and 31 more in `issues.json`

## Tool error

- **t1-pytest-dev__pytest-5413** (`t1-pytest-dev__pytest-5413.B1.shell.s0`): `search` failed with `invalid_params` 1 time(s)
  - Trace: `de4148386e2bd7190acf8d00fdbf5adc`
  - Reproduce: `cerag replay runs/bp58/confirm/bundles/t1-pytest-dev__pytest-5413.B1.shell.s0`
- **t3-pylint-6574d715c2** (`t3-pylint-6574d715c2.B1.shell.s0`): `search` failed with `invalid_params` 1 time(s)
  - Trace: `8124fd416ed065bf248340a92148c855`
  - Reproduce: `cerag replay runs/bp58/confirm/bundles/t3-pylint-6574d715c2.B1.shell.s0`
- **t3-pylint-68107f722b** (`t3-pylint-68107f722b.B1.shell.s0`): `tree` failed with `not_found` 1 time(s)
  - Trace: `590c79fa536dd12ac9fed17a5f48e284`
  - Reproduce: `cerag replay runs/bp58/confirm/bundles/t3-pylint-68107f722b.B1.shell.s0`
- and 2 more in `issues.json`

## Budget exhausted

- **t3-pytest-54a154c86f** (`t3-pytest-54a154c86f.B1.shell.s0`): budget exhausted; answered on the last turn
  - Trace: `eed60c56be994b5f8ff3c58c4b75ed10`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/confirm/bundles/t3-pytest-54a154c86f.B1.shell.s0 --mode model`
