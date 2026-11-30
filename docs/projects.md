# Projects, dependencies and build targets (BP-17)

Every generation knows its projects, what each depends on, and what it builds. That keeps answers
inside the right part of a monorepo and makes dependencies, licences and build scopes known.

Code: `crates/cerag-projects` (parsers and the project graph), read by `crates/cerag-catalog/src/graph.rs`
and stored with the link table (`crates/cerag-link`). Licence headers, documentation sections and
configuration-key literals are extracted with the facts (`crates/cerag-parse/src/docs.rs`).

## What is read

The graph build reads every project file of the generation, skipping files classified as sensitive,
secret-bearing, binary, ignored or LFS pointers. Limits: 32 MB per lockfile, 4 MB per other file and
256 MB per build. Parsing is static: no build tool, package manager or script runs (GRA-071's
commands need the sandbox of BP-36).

| Ecosystem | Manifests | Lockfiles |
|---|---|---|
| npm, pnpm, Yarn | `package.json` (workspaces, dependency sections, `bin`, `main`/`exports`, `scripts.test`), `pnpm-workspace.yaml` | `package-lock.json` and `npm-shrinkwrap.json` (formats 1 to 3), `pnpm-lock.yaml` (5 to 9), `yarn.lock` (v1 and Berry) |
| pip, Poetry, uv, Pipenv | `pyproject.toml` (PEP 621, PEP 735 groups, Poetry, uv workspaces and sources), `setup.cfg`, `setup.py` (literal arguments), `requirements*.txt` and `requirements/*.txt` (pins and `--hash`), `Pipfile` | `poetry.lock`, `uv.lock`, `Pipfile.lock` |
| Maven, Gradle | `pom.xml` (properties, `dependencyManagement`, modules, licences), `build.gradle(.kts)`, `settings.gradle(.kts)`, `gradle/libs.versions.toml` | `gradle.lockfile` |
| Go | `go.mod` (requires, `// indirect`, local `replace`), `go.work` | `go.sum` (integrity hashes) |
| Cargo | `Cargo.toml` (packages, workspaces, `workspace = true` inheritance, target-specific tables, `[lib]`, `[[bin]]`, `[[test]]` and the rest) | `Cargo.lock` |
| CMake, Conan, vcpkg | `CMakeLists.txt` (`project`, `add_library`, `add_executable`, `add_test`, `find_package`, `FetchContent_Declare`, `CPMAddPackage`, `target_link_libraries`), `conanfile.txt`, `conanfile.py`, `vcpkg.json` | `conan.lock` |
| NuGet | `*.csproj`, `*.fsproj`, `*.vbproj` (`PackageReference`, `ProjectReference`, `OutputType`, test SDKs, licence expression), `Directory.Packages.props`, `packages.config` | `packages.lock.json` |
| Bazel | `MODULE.bazel` (`module`, `bazel_dep`), `WORKSPACE`, `BUILD` and `BUILD.bazel` (rule calls) | |

A file that does not parse adds a warning (`cerag graph stats` prints them) and nothing else. Warnings
carry the path and a line number, never file content.

## Projects (ING-031, GRA-072)

- **One project per manifest directory and ecosystem family** (JavaScript, Python, JVM, Go, Rust,
  native, .NET, Bazel). Several manifests of one family in one directory make one project:
  `CMakeLists.txt`, `conanfile.txt` and `vcpkg.json` side by side are one native project with three
  ecosystems; `pyproject.toml` and `requirements.txt` are one Python project.
- **Names** come from the manifest: the npm or Cargo package name, the Go module path, Maven's
  `group:artifact`, the .NET assembly name, the Gradle path. A manifest without one is named after its
  directory.
- **Kinds:** `package`, `workspace` (a root that lists members: npm and pnpm workspaces, Cargo and uv
  workspaces, Maven modules, Gradle includes, `go.work`), `module` (Go), `requirements` (a directory with
  requirements files only), `configured`.
- **Assignment.** Every file belongs to at most one project: the one with the longest root containing
  it. When two projects share a root, the one whose family matches the file's extension wins, then the
  first (`ProjectGraph::project_of`).
- **Configuration** (`.cerag.yaml`, the fallback for unusual layouts):

```yaml
projects:
  roots:
    - path: infra          # a root with no manifest becomes a project
      name: infrastructure
    - path: go             # a root that has one is renamed
      name: svc
  exclude:
    - third_party/old      # manifests here make no projects
```

## Dependencies (ING-030, GRA-070)

Each dependency records: the project, the package name, the declared requirement, the resolved
version, the scope (`prod`, `dev`, `build`, `test`, `optional`, `peer`), whether it is direct or
transitive, the manifest (or lockfile) line that declares it, and the resolved package with its
registry, integrity hash and licence when the lockfile records them.

- **Internal edges.** A dependency is internal when its declared path is a project root (Cargo and
  Poetry paths, npm `file:` and `link:`, .NET project references, Gradle `project(":x")`, editable
  requirements, Go `replace` to a directory) or when another project of the family has its name
  (`workspace:*`, Maven coordinates).
- **Resolution.** A lockfile covers the projects of its family at or below its directory, unless a
  deeper lockfile covers them. A direct dependency's version comes from the lockfile entry the
  lockfile's importers name, else the npm install path, else Yarn's `name@requirement` keys, else the
  highest version that satisfies the requirement. Exact declarations (Go requires, Maven and NuGet
  versions, pinned requirements) are resolved without a lockfile.
- **Transitive dependencies** are the closure of a project's direct ones through the lockfile's
  dependency lists (npm, pnpm, Yarn, Cargo, Poetry, uv, NuGet). Lockfiles without lists (Pipenv,
  Gradle, Conan) give their remaining packages to the project at the lockfile's directory. `go.mod`
  already lists indirect requirements; `go.sum` adds their hashes.

## Build targets (GRA-071)

Derived statically: Cargo's explicit and conventional targets (`src/lib.rs`, `src/main.rs`,
`src/bin`, `tests`, `benches`, `examples`); npm `bin`, `main`/`exports` and `scripts.test`; Python
packages, console scripts and `tests/`; Maven and Gradle source sets (`src/main/*` as a library or,
with an application plugin or main class, a binary; `src/test/*`); Go packages (binaries under `cmd/`
or with `main.go`, `_test.go` test targets); CMake libraries, executables and tests; .NET projects by
output type and test SDK; Bazel rule calls (`*_library`, `*_binary`, `*_test`). Target dependencies
come from CMake `target_link_libraries` and Bazel `deps`. Bazel labels are relative to the Bazel
workspace root.

## Visibility and layering rules (GRA-073)

| Kind | From |
|---|---|
| `ts_references` | `tsconfig.json` `references`: the projects a composite project may import |
| `java_exports`, `java_requires` | `module-info.java` |
| `import_layers`, `import_forbidden`, `import_independence` | import-linter contracts in `.importlinter`, `setup.cfg` or `pyproject.toml` |
| `bazel_visibility` | `visibility` and `package(default_visibility)` in BUILD files |

Rules are recorded with their file and line; checking changes against them is the change agent's and
reviewer's job (BP-38, BP-39).

## Configuration keys (ING-032)

Key names, never values, from: GitHub Actions and GitLab CI (environment variables, jobs), Compose
(services, environment), Dockerfiles (`ENV`, `ARG`), `.env` files, Kubernetes manifests (resources,
container environment, ConfigMap and Secret keys), Terraform (variables, outputs, resources, modules,
data sources), Spring `application*.yml` and `.properties`, and .NET `appsettings*.json`.

A configuration key is **used by code** (a `CONFIGURES` relation) when a string literal equals it, bare
or inside `${…}`, or when code reads it as `process.env.KEY`, `import.meta.env.KEY`, `os.environ.KEY`
or `ENV.KEY`. The use is recorded on the enclosing symbol. Config keys are not graph nodes yet, so the
relation is stored beside the edges (`LinkTable::configures`).

## Documentation links (ING-033)

Markdown files are chunked by heading: each section runs from its heading to the next heading of the
same or a higher level (ATX and setext headings; fenced code is skipped). Links and code spans become
`DOCUMENTS` edges from the document:

| Written | Edge |
|---|---|
| `[text](src/store.py#L3)`, `<docs/api.md>`, `[id]: ../x.md` | the file, `resolved`, rule `doc_link` |
| `` `src/web/app.js` `` | the file, `resolved`, rule `doc_mention` |
| `` `Store.save` ``, `` `geo::Circle` `` | the symbol when one has that qualified name (`resolved`), or two or three (`candidate`) |
| `` `parse_config` ``, `` `HttpServer` `` | one to three symbols with that name, `candidate`; only names that look like code |

External URLs, anchors within the document and words such as `` `make` `` are skipped.

## Licences (CON-040)

- **Per file:** the `SPDX-License-Identifier` expression in the first 4 KiB, in the facts.
- **Per project:** the manifest's licence field, else the licence file in the project root or the
  nearest directory above. Licence files are recognised by their text (MIT, Apache-2.0, BSD-2-Clause,
  BSD-3-Clause, ISC, 0BSD, GPL-2.0, GPL-3.0, LGPL, AGPL-3.0, MPL-2.0, EPL, BSL-1.0, Unlicense,
  CC0-1.0, Zlib, PSF-2.0). Several licence files in one directory (`LICENSE-MIT`, `LICENSE-APACHE`) are
  alternatives (`OR`).
- **Per package:** what the lockfile records (npm does; most do not).
- **Exposed** by `search` with `detail: full` (each result's project and licence), by `dependencies`,
  and by `repo_map`.

## Tools

- **`dependencies`** takes a project (name or root), a package name with `direction: in`, or a file or
  directory. For a project: its projects and packages with requirement, version, scope, licence,
  registry, integrity and declaring line; `transitive` adds the lockfile's indirect packages; `in`
  lists dependents. For a file or directory: imports between files, and external modules matched to
  the declared dependency they come from (npm names, Python top-level modules with common aliases, Go
  module paths, crate names, .NET prefixes, include directories, Maven group prefixes).
- **Project scope** (GRA-072): `search` accepts project names in `paths`; `graph`, `tests` and
  `impact` take `project`. Results of the graph tools name their project, and a note counts results in
  other projects than the target's. `references` groups by project with `group_by: project`.
- **`repo_map`** lists projects with name, root, ecosystems, version, licence, target kinds and direct
  dependency count.
- **CLI:** `cerag graph projects [PROJECT]` lists projects, or one project's targets, dependencies,
  dependents and rules; `cerag graph stats` counts them.

## Evidence

| Claim | Test |
|---|---|
| Fixtures for every ecosystem: projects, names, kinds, workspaces, assignment | `crates/cerag-projects/src/tests.rs` `projects_and_assignment` |
| npm workspaces, internal edges, lockfile versions, integrity, transitive closure per member | same, `npm_workspaces_and_lockfile`, `pnpm_and_yarn_lockfiles` |
| pyproject (PEP 621, groups, extras, scripts), uv, Poetry, Pipenv, setup.cfg, setup.py, requirements with hashes and editable paths | same, `python_pyproject_uv_and_requirements`, `poetry_pipenv_setuptools` |
| Cargo workspaces, inherited dependencies, path dependencies, Cargo.lock, implicit targets | same, `cargo_workspace_and_lockfile` |
| Go modules, Maven properties and scopes, Gradle with version catalogue and lockfile | same, `go_maven_gradle` |
| CMake, Conan, vcpkg, .NET central versions and project references, Bazel targets, deps and labels | same, `native_dotnet_bazel`, `more_native_dotnet_bazel_and_config_formats` |
| Visibility rules, licences, configuration keys without values | same, `visibility_licences_and_configuration` |
| Dependency lists match the lockfiles (every locked package appears with its version) | same, `dependency_lists_match_the_lockfiles` |
| Overrides add, rename and exclude roots; bad files warn without content | same |
| Licence texts and SPDX headers | `crates/cerag-projects/src/licence.rs` unit tests |
| Markdown sections and links, fences skipped | `crates/cerag-parse/src/docs.rs` unit tests |
| `DOCUMENTS` edges, configuration-key uses, file projects in the link table | `crates/cerag-link/tests/projects.rs` |
| `dependencies` for projects, packages and directories; project-scoped `search` with licences; `repo_map` projects; project filters and crossing notes | `crates/cerag-tools/tests/project_tools.rs` |

## Measurements

On the 4,183-file corpus (121 crates from the Cargo registry, 1.1 million lines; Apple M1): 122
projects (every crate, plus the CMake project in `blake3/c`, whose nested `CMakeLists.txt` files
without `project()` join it), 2,405 dependencies (677 direct), 525 build targets, 12 configuration keys
and 1,782 `DOCUMENTS` edges. A full index takes 24 s and peaks at 494 MB, as before BP-17; the link
step takes 2.9 s. `cerag graph projects` lists them.

## Known limits

- **Static only.** Gradle builds that compute dependencies in code, CMake logic, Bazel macros and
  `setup.py` arguments that are not literals are partly or not understood. Running `cargo metadata`,
  `go list`, Bazel query or the CMake file API needs the sandbox (BP-36).
- **Fixtures, not pilots.** The exit criteria (every pilot file in the right project; dependency lists
  equal to the lockfiles) are measured on fixtures; the pilot repositories (D12) and their owners'
  review are the real test.
- **Versions without lockfiles** are only known for exact declarations. Ranges stay unresolved.
- **Licences of external packages** are known only where the lockfile records them (npm); no registry
  is contacted.
- **Maven** parent POMs outside the repository and BOM imports are not resolved; property values from
  profiles are ignored.
- **Configuration uses** match literal key names only; keys assembled at run time are missed.
- **Documentation** links are resolved for Markdown only; reStructuredText and AsciiDoc are not
  chunked yet.

## Configuration graph links (BP-47)

The service attachment turns the existing configuration keys and their
`CONFIGURES` readers into graph nodes and edges. It also recognizes literal
environment lookups and common feature flag guards. A declared key is matched
in its project when more than one project declares it. Undeclared environment
keys can be represented by a node anchored at a read site. Each edge records
its extractor rule and source location. See [services](services.md).
