# The API contract

`esignature.yaml` is the contract signxline's `/restapi/v2.1` operations are
tested against. It is generated, never edited by hand.

- `operations.yaml` lists the operations signxline implements: for each, its
  `operationId`, method and path in the source spec, and `docs`, the public
  reference page it was checked against. An operation whose names needed
  open-source SDK code to understand also names that code under `sdk`
  (`CLEAN_ROOM.md`, "Record provenance").
- `esignature.yaml` holds, for each listed operation, its method object and
  every definition it references, with names and schemas only: descriptions,
  summaries, examples and extensions are dropped. Each operation carries
  `x-source` with its reference page and the spec file and commit it came
  from. The file starts with the MIT copyright and licence notice of the
  source repository.

What signxline does differently from the documentation of these operations
is in [`docs/compat/matrix.md`](../docs/compat/matrix.md), and why in
[`docs/compat/decisions.md`](../docs/compat/decisions.md).

## Source

DocuSign's MIT-licensed
[OpenAPI-Specifications](https://github.com/docusign/OpenAPI-Specifications),
file `esignature.rest.swagger-v2.1.json`, at commit
`858a3ae59b0edbc8beea4fa3a6d7fe803833dd68` (also in `NOTICE`). Its SHA-256,
which `make api` and `make api-check` check before they read it:

```
77f1998c313d69701eca52cb80e860c2a4b7e97bdceea11fd0427f9405f06c2e  api/.cache/esignature.rest.swagger-v2.1.json
```

## Regenerating

```bash
make api        # fetch the spec into api/.cache/, check it, write esignature.yaml
make api-check  # the same, but compare: exit 1 and list each difference
```

Both need the network once (the cache is git-ignored) and are not part of
`make test` or CI. Run `make api-check` before a commit that changes `api/`.
To add an operation, add it to `operations.yaml` with its reference page,
then run `make api`.
