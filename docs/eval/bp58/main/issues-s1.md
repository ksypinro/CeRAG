# Issues

90 run bundle(s), 9 failed run(s). 0 failed run(s) have no attributed issue.

| Rank | Class | Failed runs | Runs |
|---|---|---|---|
| 1 | wrong route | 4 | 14 |
| 2 | answer cut off | 4 | 4 |
| 3 | loop | 3 | 27 |
| 4 | slow stage | 3 | 27 |
| 5 | budget exhausted | 3 | 12 |
| 6 | unused evidence | 2 | 2 |
| 7 | wrong answer with evidence | 2 | 2 |
| 8 | format miss | 1 | 1 |
| 9 | tool error | 0 | 11 |

## Wrong route

- **t1-pylint-dev__pylint-7114** (`t1-pylint-dev__pylint-7114.B1.shell.s1`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/bp58/main-s1/bundles/t1-pylint-dev__pylint-7114.B1.shell.s1`
- **t1-pytest-dev__pytest-11148** (`t1-pytest-dev__pytest-11148.B1.shell.s1`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/bp58/main-s1/bundles/t1-pytest-dev__pytest-11148.B1.shell.s1`
- **t1-pytest-dev__pytest-5227** (`t1-pytest-dev__pytest-5227.B1.shell.s1`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/bp58/main-s1/bundles/t1-pytest-dev__pytest-5227.B1.shell.s1`
- and 26 more in `issues.json`

## Answer cut off

- **t3-pylint-1a86c24deb** (`t3-pylint-1a86c24deb.B1.shell.s1`): the last model turn stopped at its output cap of 4096 tokens with no answer
  - Trace: `7bed7de5d507497b99e43cf4edb0379d`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t3-pylint-1a86c24deb.B1.shell.s1 --mode model`
- **t3-pytest-54a154c86f** (`t3-pytest-54a154c86f.B0.shell.s1`): the last model turn stopped at its output cap of 4096 tokens with no answer
  - Trace: `13eea5535bfd48b38d575de1c331d38b`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t3-pytest-54a154c86f.B0.shell.s1 --mode model`
- **t3-pytest-afc7442e22** (`t3-pytest-afc7442e22.B1.shell.s1`): the last model turn stopped at its output cap of 4096 tokens with no answer
  - Trace: `f9f0099bb84744d3ba6c95d5baabe405`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t3-pytest-afc7442e22.B1.shell.s1 --mode model`
- and 1 more in `issues.json`

## Loop

- **t1-psf__requests-2148** (`t1-psf__requests-2148.B1.shell.s1`): 3 calls left results out and no cursor was ever followed
  - Trace: `72f282158cb24c9aa8b32f6a81683dbd`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t1-psf__requests-2148.B1.shell.s1 --mode model`
- **t1-psf__requests-2317** (`t1-psf__requests-2317.B1.shell.s1`): 5 calls left results out and no cursor was ever followed
  - Trace: `5fc52f033e204d108ee4f2a9f8b68d3b`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t1-psf__requests-2317.B1.shell.s1 --mode model`
- **t1-psf__requests-863** (`t1-psf__requests-863.B1.shell.s1`): 3 calls left results out and no cursor was ever followed
  - Trace: `0e195eb67a5144c4a0b365d90ca3ed95`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t1-psf__requests-863.B1.shell.s1 --mode model`
- and 24 more in `issues.json`

## Slow stage

- **t1-psf__requests-2317** (`t1-psf__requests-2317.B1.shell.s1`): `search` took 302 ms against 300 ms (1 call(s) over); the longest stage was `fetch`
  - Trace: `5d09f7f6392751dd7feeb963a88ff09c`
  - Reproduce: `cerag replay runs/bp58/main-s1/bundles/t1-psf__requests-2317.B1.shell.s1`
- **t1-psf__requests-3362** (`t1-psf__requests-3362.B1.shell.s1`): `search` took 301 ms against 300 ms (1 call(s) over); the longest stage was `fetch`
  - Trace: `1c88202a2598c773675004730435fe36`
  - Reproduce: `cerag replay runs/bp58/main-s1/bundles/t1-psf__requests-3362.B1.shell.s1`
- **t1-pylint-dev__pylint-6506** (`t1-pylint-dev__pylint-6506.B1.shell.s1`): `search` took 352 ms against 300 ms (1 call(s) over); the longest stage was `fetch`
  - Trace: `abe7c8f06b7faad0495a9becf5f38594`
  - Reproduce: `cerag replay runs/bp58/main-s1/bundles/t1-pylint-dev__pylint-6506.B1.shell.s1`
- and 28 more in `issues.json`

## Budget exhausted

- **t1-psf__requests-2148** (`t1-psf__requests-2148.B1.shell.s1`): budget exhausted; answered on the last turn
  - Trace: `72f282158cb24c9aa8b32f6a81683dbd`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t1-psf__requests-2148.B1.shell.s1 --mode model`
- **t1-psf__requests-2317** (`t1-psf__requests-2317.B1.shell.s1`): budget exhausted; answered on the last turn
  - Trace: `5fc52f033e204d108ee4f2a9f8b68d3b`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t1-psf__requests-2317.B1.shell.s1 --mode model`
- **t1-pylint-dev__pylint-7080** (`t1-pylint-dev__pylint-7080.B0.shell.s1`): budget exhausted; answered on the last turn
  - Trace: `02f63335674640769a4d8cf01dadc637`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t1-pylint-dev__pylint-7080.B0.shell.s1 --mode model`
- and 9 more in `issues.json`

## Unused evidence

- **t3-pylint-811b35d0a3** (`t3-pylint-811b35d0a3.B0.shell.s1`): a gold file was returned or opened and never cited in the answer
  - Trace: `ae77f427616245a1a6d47f53e11d997c`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t3-pylint-811b35d0a3.B0.shell.s1 --mode model`
- **t3-pylint-ff64888cc0** (`t3-pylint-ff64888cc0.B0.shell.s1`): a gold file was returned or opened and never cited in the answer
  - Trace: `1f76e0172c484b3989edc3648b3a63f3`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t3-pylint-ff64888cc0.B0.shell.s1 --mode model`

## Wrong answer with evidence

- **t3-pylint-ff64888cc0** (`t3-pylint-ff64888cc0.B1.shell.s1`): a gold file was cited and the answer was still graded wrong
  - Trace: `35b540f3f21d4e01afcb94c7aaa75837`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t3-pylint-ff64888cc0.B1.shell.s1 --mode model`
- **t3-pytest-e622cb7c41** (`t3-pytest-e622cb7c41.B1.shell.s1`): a gold file was cited and the answer was still graded wrong
  - Trace: `16565541a4574e5c8f92c8ec8cc12a16`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t3-pytest-e622cb7c41.B1.shell.s1 --mode model`

## Format miss

- **t1-pytest-dev__pytest-7220** (`t1-pytest-dev__pytest-7220.B0.shell.s1`): the answer has no final JSON object with `locations`, so it could not be graded
  - Trace: `b6fd917912e74613bae31a428d114d94`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t1-pytest-dev__pytest-7220.B0.shell.s1 --mode model`

## Tool error

- **t1-pylint-dev__pylint-7993** (`t1-pylint-dev__pylint-7993.B1.shell.s1`): `search` failed with `invalid_params` 2 time(s)
  - Trace: `ea39c54531b69cf44c1f34033b9cdd67`
  - Reproduce: `cerag replay runs/bp58/main-s1/bundles/t1-pylint-dev__pylint-7993.B1.shell.s1`
- **t1-pytest-dev__pytest-5103** (`t1-pytest-dev__pytest-5103.B1.shell.s1`): `search` failed with `invalid_params` 1 time(s)
  - Trace: `20bdd545ee076fc5368a914784e3df14`
  - Reproduce: `cerag replay runs/bp58/main-s1/bundles/t1-pytest-dev__pytest-5103.B1.shell.s1`
- **t1-pytest-dev__pytest-5227** (`t1-pytest-dev__pytest-5227.B0.shell.s1`): `search` returned an error to the model 1 time(s)
  - Trace: `8c7a2828a8114bbc8ccdedf0590bcb6b`
  - Reproduce: `python3 -m cerag_eval replay runs/bp58/main-s1/bundles/t1-pytest-dev__pytest-5227.B0.shell.s1 --mode model`
- and 9 more in `issues.json`
