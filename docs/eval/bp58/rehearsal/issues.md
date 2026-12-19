# Issues

90 run bundle(s), 58 failed run(s). 0 failed run(s) have no attributed issue.

| Rank | Class | Failed runs | Runs |
|---|---|---|---|
| 1 | retrieval miss | 41 | 41 |
| 2 | slow stage | 24 | 36 |
| 3 | unused evidence | 14 | 14 |
| 4 | loop | 11 | 14 |
| 5 | tool error | 4 | 4 |
| 6 | ranking miss | 3 | 3 |
| 7 | wrong route | 0 | 3 |

## Retrieval miss

- **t1-psf__requests-2148** (`t1-psf__requests-2148.B0.shell.s0`): no gold file was among the candidates, the results or the opened files
  - Trace: `2ea7497cb39a446f9ab9d3054f829231`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-psf__requests-2148.B0.shell.s0 --mode retrieval`
- **t1-psf__requests-2148** (`t1-psf__requests-2148.B1.shell.s0`): no gold file was among the candidates, the results or the opened files
  - Trace: `f8f6b56307ca463490f71674236acdca`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-psf__requests-2148.B1.shell.s0 --mode retrieval`
- **t1-psf__requests-2674** (`t1-psf__requests-2674.B1.shell.s0`): no gold file was among the candidates, the results or the opened files
  - Trace: `fa766e4c0e4640f882696607505a262b`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-psf__requests-2674.B1.shell.s0 --mode retrieval`
- and 38 more in `issues.json`

## Slow stage

- **t1-psf__requests-3362** (`t1-psf__requests-3362.B1.shell.s0`): `search` took 304 ms against 300 ms (1 call(s) over); the longest stage was `fetch`
  - Trace: `8cdff10b7e3ba76e9b30a26f0aeda551`
  - Reproduce: `cerag replay runs/rehearsal/bundles/t1-psf__requests-3362.B1.shell.s0`
- **t1-pylint-dev__pylint-5859** (`t1-pylint-dev__pylint-5859.B1.shell.s0`): `search` took 370 ms against 300 ms (1 call(s) over); the longest stage was `fetch`
  - Trace: `3ac6ac0c4f82bce0b16fd6ce183d5fb9`
  - Reproduce: `cerag replay runs/rehearsal/bundles/t1-pylint-dev__pylint-5859.B1.shell.s0`
- **t1-pylint-dev__pylint-6506** (`t1-pylint-dev__pylint-6506.B1.shell.s0`): `search` took 416 ms against 300 ms (1 call(s) over); the longest stage was `fetch`
  - Trace: `6dbc6835309d9e7564a1769f1a1cd490`
  - Reproduce: `cerag replay runs/rehearsal/bundles/t1-pylint-dev__pylint-6506.B1.shell.s0`
- and 33 more in `issues.json`

## Unused evidence

- **t1-pytest-dev__pytest-7490** (`t1-pytest-dev__pytest-7490.B1.shell.s0`): a gold file was returned or opened and never cited in the answer
  - Trace: `d8d1b07015cc47bda0752e9216b8704e`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-pytest-dev__pytest-7490.B1.shell.s0 --mode model`
- **t1-pytest-dev__pytest-8906** (`t1-pytest-dev__pytest-8906.B1.shell.s0`): a gold file was returned or opened and never cited in the answer
  - Trace: `0c88ccc844284f1b9f83d08eb5a29642`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-pytest-dev__pytest-8906.B1.shell.s0 --mode model`
- **t3-pylint-4fb07dfe2c** (`t3-pylint-4fb07dfe2c.B1.shell.s0`): a gold file was returned or opened and never cited in the answer
  - Trace: `cfcd5bf60ef3467eb541f54f0aaf5e80`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t3-pylint-4fb07dfe2c.B1.shell.s0 --mode model`
- and 11 more in `issues.json`

## Loop

- **t1-psf__requests-3362** (`t1-psf__requests-3362.B1.shell.s0`): 5 calls left results out and no cursor was ever followed
  - Trace: `8fbc53f85ee14e7b99cfcc76630e8f4e`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-psf__requests-3362.B1.shell.s0 --mode model`
- **t1-pylint-dev__pylint-7993** (`t1-pylint-dev__pylint-7993.B1.shell.s0`): 3 calls left results out and no cursor was ever followed
  - Trace: `23e78e78671a4ac7afd80ddc4cbc447b`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-pylint-dev__pylint-7993.B1.shell.s0 --mode model`
- **t1-pytest-dev__pytest-11148** (`t1-pytest-dev__pytest-11148.B1.shell.s0`): 4 calls left results out and no cursor was ever followed
  - Trace: `9f8a1ee34ae044b0993d790a1f2d45f4`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-pytest-dev__pytest-11148.B1.shell.s0 --mode model`
- and 11 more in `issues.json`

## Tool error

- **t1-pylint-dev__pylint-6506** (`t1-pylint-dev__pylint-6506.B0.shell.s0`): `read_file` returned an error to the model 2 time(s)
  - Trace: `57a4decf9542483a86110d13f74f98e5`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-pylint-dev__pylint-6506.B0.shell.s0 --mode model`
- **t1-pytest-dev__pytest-5221** (`t1-pytest-dev__pytest-5221.B1.shell.s0`): `open` failed with `not_found` 1 time(s)
  - Trace: `4094d4021aeddd5436e68bf18373cc3b`
  - Reproduce: `cerag replay runs/rehearsal/bundles/t1-pytest-dev__pytest-5221.B1.shell.s0`
- **t1-pytest-dev__pytest-5495** (`t1-pytest-dev__pytest-5495.B0.shell.s0`): `read_file` returned an error to the model 2 time(s)
  - Trace: `e766b855c94b4ce28997905b3eefe862`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-pytest-dev__pytest-5495.B0.shell.s0 --mode model`
- and 1 more in `issues.json`

## Ranking miss

- **t1-psf__requests-3362** (`t1-psf__requests-3362.B1.shell.s0`): a gold file was among the candidates and ranked below everything returned
  - Trace: `8cdff10b7e3ba76e9b30a26f0aeda551`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-psf__requests-3362.B1.shell.s0 --mode retrieval`
- **t1-pytest-dev__pytest-7168** (`t1-pytest-dev__pytest-7168.B1.shell.s0`): a gold file was among the candidates and ranked below everything returned
  - Trace: `f9cc15581edd1d12b39c6a722763bbec`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-pytest-dev__pytest-7168.B1.shell.s0 --mode retrieval`
- **t1-pytest-dev__pytest-7432** (`t1-pytest-dev__pytest-7432.B1.shell.s0`): a gold file was among the candidates and ranked below everything returned
  - Trace: `542d0667ed7ee04db8c3e47bcdc95a02`
  - Reproduce: `python3 -m cerag_eval replay runs/rehearsal/bundles/t1-pytest-dev__pytest-7432.B1.shell.s0 --mode retrieval`

## Wrong route

- **t1-pytest-dev__pytest-7220** (`t1-pytest-dev__pytest-7220.B1.shell.s0`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/rehearsal/bundles/t1-pytest-dev__pytest-7220.B1.shell.s0`
- **t1-pytest-dev__pytest-9359** (`t1-pytest-dev__pytest-9359.B1.shell.s0`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/rehearsal/bundles/t1-pytest-dev__pytest-9359.B1.shell.s0`
- **t3-requests-5287b8cd9f** (`t3-requests-5287b8cd9f.B1.shell.s0`): a search found nothing on its route while another route found a gold file
  - Reproduce: `cerag replay runs/rehearsal/bundles/t3-requests-5287b8cd9f.B1.shell.s0`
