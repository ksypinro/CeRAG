# Issues

90 run bundle(s), 23 failed run(s). 0 failed run(s) have no attributed issue.

| Rank | Class | Failed runs | Runs |
|---|---|---|---|
| 1 | unused evidence | 20 | 20 |
| 2 | budget exhausted | 14 | 14 |
| 3 | loop | 8 | 27 |
| 4 | wrong route | 6 | 22 |
| 5 | slow stage | 5 | 23 |
| 6 | tool error | 2 | 14 |
| 7 | answer cut off | 2 | 2 |
| 8 | wrong answer with evidence | 1 | 1 |

## Unused evidence

- **t1-psf__requests-2148** (`t1-psf__requests-2148.B1.shell.s0`): a gold file was returned or opened and never cited in the answer
  - Trace: `8c47082faecf49e5a843048021819b6f`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-psf__requests-2148.B1.shell.s0 --mode model`
- **t1-psf__requests-2674** (`t1-psf__requests-2674.B1.shell.s0`): a gold file was returned or opened and never cited in the answer
  - Trace: `a2db42bea2404f06b137d9842cc57d22`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-psf__requests-2674.B1.shell.s0 --mode model`
- **t1-pylint-dev__pylint-5859** (`t1-pylint-dev__pylint-5859.B0.shell.s0`): a gold file was returned or opened and never cited in the answer
  - Trace: `73b598eef75f408eb33c02bb1e5b5f74`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-pylint-dev__pylint-5859.B0.shell.s0 --mode model`
- and 17 more in `issues.json`

## Budget exhausted

- **t1-psf__requests-2148** (`t1-psf__requests-2148.B1.shell.s0`): budget exhausted
  - Trace: `8c47082faecf49e5a843048021819b6f`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-psf__requests-2148.B1.shell.s0 --mode model`
- **t1-psf__requests-2674** (`t1-psf__requests-2674.B1.shell.s0`): budget exhausted
  - Trace: `a2db42bea2404f06b137d9842cc57d22`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-psf__requests-2674.B1.shell.s0 --mode model`
- **t1-pylint-dev__pylint-5859** (`t1-pylint-dev__pylint-5859.B0.shell.s0`): budget exhausted
  - Trace: `73b598eef75f408eb33c02bb1e5b5f74`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-pylint-dev__pylint-5859.B0.shell.s0 --mode model`
- and 11 more in `issues.json`

## Loop

- **t1-psf__requests-1963** (`t1-psf__requests-1963.B1.shell.s0`): 3 calls left results out and no cursor was ever followed
  - Trace: `7e8d877fdc734f398f023936e3f2b74d`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-psf__requests-1963.B1.shell.s0 --mode model`
- **t1-psf__requests-2148** (`t1-psf__requests-2148.B1.shell.s0`): 3 calls left results out and no cursor was ever followed
  - Trace: `8c47082faecf49e5a843048021819b6f`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-psf__requests-2148.B1.shell.s0 --mode model`
- **t1-psf__requests-2317** (`t1-psf__requests-2317.B1.shell.s0`): 4 calls left results out and no cursor was ever followed
  - Trace: `d82e2baf8b3e4ac5a320619673264f8f`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-psf__requests-2317.B1.shell.s0 --mode model`
- and 24 more in `issues.json`

## Wrong route

- **t1-psf__requests-1963** (`t1-psf__requests-1963.B1.shell.s0`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/bp58/main-s0/bundles/t1-psf__requests-1963.B1.shell.s0`
- **t1-pylint-dev__pylint-7228** (`t1-pylint-dev__pylint-7228.B1.shell.s0`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/bp58/main-s0/bundles/t1-pylint-dev__pylint-7228.B1.shell.s0`
- **t1-pylint-dev__pylint-7993** (`t1-pylint-dev__pylint-7993.B1.shell.s0`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/bp58/main-s0/bundles/t1-pylint-dev__pylint-7993.B1.shell.s0`
- and 63 more in `issues.json`

## Slow stage

- **t1-psf__requests-2317** (`t1-psf__requests-2317.B1.shell.s0`): `search` took 355 ms against 300 ms (1 call(s) over); the longest stage was `render`
  - Trace: `e7be7e0407b93f8835b438ab72dc84fb`
  - Reproduce: `cerag replay runs/bp58/main-s0/bundles/t1-psf__requests-2317.B1.shell.s0`
- **t1-pylint-dev__pylint-6506** (`t1-pylint-dev__pylint-6506.B1.shell.s0`): `search` took 432 ms against 300 ms (1 call(s) over); the longest stage was `fetch`
  - Trace: `122cc41f5649b2eca2a13e590d2fbf26`
  - Reproduce: `cerag replay runs/bp58/main-s0/bundles/t1-pylint-dev__pylint-6506.B1.shell.s0`
- **t1-pylint-dev__pylint-7228** (`t1-pylint-dev__pylint-7228.B1.shell.s0`): `search` took 434 ms against 300 ms (1 call(s) over); the longest stage was `fetch`
  - Trace: `6afb153755cd2b9951293e774f0feacf`
  - Reproduce: `cerag replay runs/bp58/main-s0/bundles/t1-pylint-dev__pylint-7228.B1.shell.s0`
- and 24 more in `issues.json`

## Tool error

- **t1-psf__requests-1963** (`t1-psf__requests-1963.B1.shell.s0`): `tree` failed with `not_found` 1 time(s)
  - Trace: `7a0acf0adb4112d2b305e74fe8d6ca9c`
  - Reproduce: `cerag replay runs/bp58/main-s0/bundles/t1-psf__requests-1963.B1.shell.s0`
- **t1-psf__requests-863** (`t1-psf__requests-863.B1.shell.s0`): `tree` failed with `not_found` 1 time(s)
  - Trace: `c18693f3453e545ced993c9a62b726f4`
  - Reproduce: `cerag replay runs/bp58/main-s0/bundles/t1-psf__requests-863.B1.shell.s0`
- **t1-pylint-dev__pylint-7114** (`t1-pylint-dev__pylint-7114.B0.shell.s0`): `search` returned an error to the model 1 time(s)
  - Trace: `e215550d78894a02bd293a6a526da500`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-pylint-dev__pylint-7114.B0.shell.s0 --mode model`
- and 15 more in `issues.json`

## Answer cut off

- **t1-psf__requests-3362** (`t1-psf__requests-3362.B1.shell.s0`): the last model turn stopped at its output cap of 4096 tokens with no answer
  - Trace: `a5a94c0d33704924bb91156663e5945d`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-psf__requests-3362.B1.shell.s0 --mode model`
- **t3-pylint-811b35d0a3** (`t3-pylint-811b35d0a3.B0.shell.s0`): the last model turn stopped at its output cap of 4096 tokens with no answer
  - Trace: `bf86f4d911be4ec1a0f6580763a685ce`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t3-pylint-811b35d0a3.B0.shell.s0 --mode model`

## Wrong answer with evidence

- **t1-psf__requests-1963** (`t1-psf__requests-1963.B1.shell.s0`): a gold file was cited and the answer was still graded wrong
  - Trace: `7e8d877fdc734f398f023936e3f2b74d`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s0/bundles/t1-psf__requests-1963.B1.shell.s0 --mode model`
