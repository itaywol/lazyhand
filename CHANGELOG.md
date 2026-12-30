# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.8.1](https://github.com/itaywol/lazyhand/compare/v0.8.0...v0.8.1) (2026-12-30)


### Bug Fixes

* treat macOS path aliases as the same location ([#128](https://github.com/itaywol/lazyhand/issues/128)) ([c328429](https://github.com/itaywol/lazyhand/commit/c3284298e60b767a68f8a0f7b53209543bba67bf6f22f00ee0f6fd40d8c069cc))

## [0.8.0](https://github.com/itaywol/lazyhand/compare/v0.7.0...v0.8.0) (2026-12-30)


### Features

* **tui:** add Workflows, Launch and Run screens with mouse support ([#125](https://github.com/itaywol/lazyhand/issues/125)) ([9fe1bee](https://github.com/itaywol/lazyhand/commit/9fe1bee4bb4d596f4afe472ddcf19dbbeccd669d028637432956022cf3eb8b61))

## [0.7.0](https://github.com/itaywol/lazyhand/compare/v0.6.0...v0.7.0) (2026-12-29)


### ⚠ BREAKING CHANGES

* **workflows:** Outside the source workspace, interactive runs target the launch directory and headless runs require --dir. Pass the source workspace explicitly to keep the previous working directory. Check and promote drafts before running them.

### Features

* **workflows:** author and run workflows from any project ([#120](https://github.com/itaywol/lazyhand/issues/120)) ([0ad9eeb](https://github.com/itaywol/lazyhand/commit/0ad9eeb207e3b8077fcc42297f2a74a925e44e0c2cc231c82ffcd381b2d57913))

## [0.6.0](https://github.com/itaywol/lazyhand/compare/v0.5.0...v0.6.0) (2026-12-25)


### Features

* grok cli hints, live step activity, history rerun, generated lua typings ([#114](https://github.com/itaywol/lazyhand/issues/114)) ([3fb9939](https://github.com/itaywol/lazyhand/commit/3fb99396dce81590bce6f8d66b37884504cfe10c14776dbf2a1287922f0857f7))

## [0.5.0](https://github.com/itaywol/lazyhand/compare/v0.4.0...v0.5.0) (2026-12-24)


### Features

* **tui:** show inline checks/decisions and support multiline input ([#112](https://github.com/itaywol/lazyhand/issues/112)) ([4e3e29f](https://github.com/itaywol/lazyhand/commit/4e3e29faaa4f526f55bda0f98ffc94b95463a55c4c7116afc0750b493301a889))


### Bug Fixes

* **cli:** unify lazyhand new provider defaults and omit schema header on --no-lsp ([#106](https://github.com/itaywol/lazyhand/issues/106)) ([19d9601](https://github.com/itaywol/lazyhand/commit/19d960116755fc5e99eaf58269333084039652075122ac43c43d44671d27a30c))
* **providers:** add grok_cli judge, schema fallback, and real doctor auth checks ([#104](https://github.com/itaywol/lazyhand/issues/104)) ([933e7af](https://github.com/itaywol/lazyhand/commit/933e7afeb7bef47cefc22a807d0416878221ca67ec9c5430e37b2abe26c77ffb))
* **runtime:** anchor path_within at workspace root, improve fs.read/input.ask errors, and add check.record severity ([#107](https://github.com/itaywol/lazyhand/issues/107)) ([330d949](https://github.com/itaywol/lazyhand/commit/330d949d1657cc0847e94c88f5e6ff088c7fae86611c4066b1b31667bf95d3c2))

## [0.4.0](https://github.com/itaywol/lazyhand/compare/v0.3.0...v0.4.0) (2026-12-23)


### ⚠ BREAKING CHANGES

* rename harness to workflow across CLI, Lua, daemon, and docs ([#91](https://github.com/itaywol/lazyhand/issues/91))

### Features

* **cli:** group command tree and add workflow diff and grants dry-run ([#93](https://github.com/itaywol/lazyhand/issues/93)) ([a4d0a8d](https://github.com/itaywol/lazyhand/commit/a4d0a8d7810f5aaf330afaf64881726956d87adf01391695329ef980967dc6ee))
* **nix:** disable setup feature in NixOS and Home Manager package builds ([#96](https://github.com/itaywol/lazyhand/issues/96)) ([d3e735d](https://github.com/itaywol/lazyhand/commit/d3e735db90cb7baff5537748bf5f8a02efca7f1b0cb3bcfa3bd04754995620b8))
* **release:** add .deb/.rpm assets, binstall metadata, and package manifests ([#95](https://github.com/itaywol/lazyhand/issues/95)) ([7c52b8d](https://github.com/itaywol/lazyhand/commit/7c52b8db38eee5dec0ab54eae66e0d504d361555ff24fef549e2e9ad1f2ba0e3))
* **tui:** add CLI commands and draft promote to command palette ([#97](https://github.com/itaywol/lazyhand/issues/97)) ([d8f1d91](https://github.com/itaywol/lazyhand/commit/d8f1d9111dab73e36c95d33525b232a0a9a1f11a4de36d0c08ff9fbeea155863))
* **tui:** upgrade sidebar to collapsible workspaces view ([#94](https://github.com/itaywol/lazyhand/issues/94)) ([72721df](https://github.com/itaywol/lazyhand/commit/72721df91b7f4ef7120f0724d7765dfd99b2a02ec46c1c0cddd4eb74f69c13a3))


### Code Refactoring

* rename harness to workflow across CLI, Lua, daemon, and docs ([#91](https://github.com/itaywol/lazyhand/issues/91)) ([552b4b2](https://github.com/itaywol/lazyhand/commit/552b4b2e9cb4351b5765bf4a5d350de6bcce8808e3a4f86185e77f29a8d0e666))

## [0.3.0](https://github.com/itaywol/lazyhand/compare/v0.2.2...v0.3.0) (2026-12-22)


### Features

* add a daemon project template ([#87](https://github.com/itaywol/lazyhand/issues/87)) ([c20b041](https://github.com/itaywol/lazyhand/commit/c20b041ff3bc784c4ca9ac0858ac561c6a851840771a69f531a02210024f0482))
* add Grok CLI agent provider and live tool-call subgraphs ([#73](https://github.com/itaywol/lazyhand/issues/73)) ([cbd55fd](https://github.com/itaywol/lazyhand/commit/cbd55fde46ad1110691ad7a89b0beb40dee0c70747425ef2f6220a950e5bfeee))
* add hot-loadable workflow registry and lazyhand daemon ([#77](https://github.com/itaywol/lazyhand/issues/77)) ([884235e](https://github.com/itaywol/lazyhand/commit/884235ebff4e375872e94b6adaf7fc7fc17c44bf586fd91e7d57f42cdf51573d))
* add optional tui, setup, and repl CLI features ([#78](https://github.com/itaywol/lazyhand/issues/78)) ([ffa29dd](https://github.com/itaywol/lazyhand/commit/ffa29dd12e351c0b59e70508013ce3eaa3c3716384efcacf1634c2fccf6d5e48))
* add remote TUI and daemon client commands ([#80](https://github.com/itaywol/lazyhand/issues/80)) ([b7ad013](https://github.com/itaywol/lazyhand/commit/b7ad013035530fce1ef8925d3fbd9fbae40e332ef0d90b16a83838ca43294a94))
* add Telegram approvals beside the terminal ([#76](https://github.com/itaywol/lazyhand/issues/76)) ([a76b129](https://github.com/itaywol/lazyhand/commit/a76b12955b2691e6b1b431b899f26f67dccd884e9bd40ad3526cd9adf8d21183))
* **nix:** add NixOS and Home Manager modules ([#82](https://github.com/itaywol/lazyhand/issues/82)) ([04acf87](https://github.com/itaywol/lazyhand/commit/04acf8726cb0640ddbf5a35d0c0c3c47c57cd13df3a4584c3c3247db41f27adb))
* **nix:** install completions, man pages, and editor assets ([#79](https://github.com/itaywol/lazyhand/issues/79)) ([2ed505d](https://github.com/itaywol/lazyhand/commit/2ed505d541ce5f780847a99395b62dbdb61ddb5a8db68d2cf81ad994d1a4610d))
* open local and remote workspaces in one TUI ([#86](https://github.com/itaywol/lazyhand/issues/86)) ([4da81ab](https://github.com/itaywol/lazyhand/commit/4da81ab781bc5d17acac9062fb8ecd94afbe9de888d18d598547ad0424904ed0))
* open with no workflows and stop scaffolding a root workflow ([#85](https://github.com/itaywol/lazyhand/issues/85)) ([2a78a73](https://github.com/itaywol/lazyhand/commit/2a78a7366e922ff13a4e221cbcb5998052b2e698e1ef45e5d9cb6c92d45b4d40))
* **secrets:** resolve secrets with the 1Password CLI ([#75](https://github.com/itaywol/lazyhand/issues/75)) ([c5b652f](https://github.com/itaywol/lazyhand/commit/c5b652f1cec91934b42734411bedbfd0b11011a6607f69a3fc7ac7543df8ce70))


### Bug Fixes

* **nix:** create missing daemon roots and drop unused module options ([#84](https://github.com/itaywol/lazyhand/issues/84)) ([9e128dc](https://github.com/itaywol/lazyhand/commit/9e128dc0f3feb52fb28a5aad9c64f8450c697147e4e12a8b04270915742f8891))

## [0.2.2](https://github.com/itaywol/lazyhand/compare/v0.2.1...v0.2.2) (2026-12-20)


### Bug Fixes

* **release:** authenticate Homebrew tap checkout with actions/checkout ([#64](https://github.com/itaywol/lazyhand/issues/64)) ([228a613](https://github.com/itaywol/lazyhand/commit/228a613b14bf6c9b2e34c55d7961bd16be7776b810b8732efec534487e06ab78))

## [0.2.1](https://github.com/itaywol/lazyhand/compare/v0.2.0...v0.2.1) (2026-12-20)


### Bug Fixes

* **docker:** use minimal debian:trixie-slim base image ([#62](https://github.com/itaywol/lazyhand/issues/62)) ([c837c44](https://github.com/itaywol/lazyhand/commit/c837c445f5803ad1cff4f106632c67a63f6886a6f3cfd1ad9719ba6b5a00cebf))

## [0.2.0](https://github.com/itaywol/lazyhand/compare/v0.1.0...v0.2.0) (2026-12-20)


### Features

* publish multi-arch GHCR images and update Homebrew ([#60](https://github.com/itaywol/lazyhand/issues/60)) ([f09de3f](https://github.com/itaywol/lazyhand/commit/f09de3fbfdbf490436720128fd09df043176e2c8609ab49d6edead75692f9d0a))

## [0.1.0](https://github.com/itaywol/lazyhand/compare/v0.1.0-beta.1...v0.1.0) (2026-12-20)


### Features

* add Braille mascot animation and update help slogan ([c5afe3d](https://github.com/itaywol/lazyhand/commit/c5afe3d98ecb45545ef380972e74e5523cf5f03739527c91fb1ab91ba6ee21d5))
* add Braille mascot animation and update help slogan ([0392427](https://github.com/itaywol/lazyhand/commit/0392427243a6820882220ad3193104cd44fd7601f60757a8063df9f419a3b04a))
* add Nix flake for installing lazyhand ([faf7409](https://github.com/itaywol/lazyhand/commit/faf7409765fd72b35a7f33c09316a39865e75de12649e9a10352018e3508e16f))
* add Nix flake for installing lazyhand ([4c5d845](https://github.com/itaywol/lazyhand/commit/4c5d84599122af6a099dd4d8c536552c95ae2898cbea47a6af9c28c1809df41b))
* add step-labeled graphs, shared interactions and a workspace TUI ([#42](https://github.com/itaywol/lazyhand/issues/42)) ([3bd503e](https://github.com/itaywol/lazyhand/commit/3bd503ea91ff5f5cff77c33380d9d1489aac1b0b187899dcdbf48db20d3b5b76))
* **cli:** add shell completions and editor setup ([#40](https://github.com/itaywol/lazyhand/issues/40)) ([3794318](https://github.com/itaywol/lazyhand/commit/3794318f0554ded64456726207be97df5d154301b1131d2f0b43c8707f79e8a8))
* **cli:** split machine setup from project scaffolding ([5a74ebf](https://github.com/itaywol/lazyhand/commit/5a74ebfc39a9172fb1cc7ba1c569ff817ccdc7ab0ad7ff69429e50831bfd3ebf))
* improve missing-workspace onboarding and expand project templates ([#44](https://github.com/itaywol/lazyhand/issues/44)) ([86107f2](https://github.com/itaywol/lazyhand/commit/86107f2f1b81c442204a1f1df2d7a44a0b69f3d15d0460393e744d8be2a67b1b))
* **install:** prerelease fallback, installer tests, and CI binary install ([d87ac90](https://github.com/itaywol/lazyhand/commit/d87ac902650324ffd876917a0abdcc4865565817addc47486813b390c00704c6))
* refresh brand kit, idle mascot, and man pages ([ddd84f9](https://github.com/itaywol/lazyhand/commit/ddd84f9177368b48b434018503c127f196ca1a519a6da1dd99a9f2f177e19bac))
* refresh brand kit, idle mascot, and man pages ([6e245bc](https://github.com/itaywol/lazyhand/commit/6e245bce112ef04c53c25b9618d6909c90bd5e89b9653f14944fd9bc308b0341))
* render asset-driven ASCII mascots in help and the idle TUI ([ef4302e](https://github.com/itaywol/lazyhand/commit/ef4302eaadb2bd95ec9b6a20c158f46bb5c8f180d98eef0728db9b0fed6a0335))
* render asset-driven ASCII mascots in help and the idle TUI ([71b4ecf](https://github.com/itaywol/lazyhand/commit/71b4ecf65df87a7580da22f2eef4dc181251d62c2a344ee84564e5125dcf901a))
* **runtime,format:** agent checks, validation errors, and test-mock DX ([afbf4f1](https://github.com/itaywol/lazyhand/commit/afbf4f1e0fe8eb1b7926546bcfc5ef94f904650df6dfb11651471a4d36d6bbdf))
* **runtime:** neutral core primitives and remove implicit provider ([a86b739](https://github.com/itaywol/lazyhand/commit/a86b739433e0f303ae1df50678ef9e24b9275891ba3ede75427aa247e240cb61))


### Bug Fixes

* align LuaLS 5.5, schemas, workflow hygiene, and docs ([8c317c6](https://github.com/itaywol/lazyhand/commit/8c317c6cfb828148391cfa9693295f71a117f85ab1cc11b005465dc4bb49bf98))
* align LuaLS 5.5, schemas, workflow hygiene, and docs ([70ff274](https://github.com/itaywol/lazyhand/commit/70ff2745ed113246dde9e6220d63a5cb477061e17604ae5e19d10e0ee6c983a6))
* **ci:** match installer next steps as literal text ([6f19d8e](https://github.com/itaywol/lazyhand/commit/6f19d8e5acb3cea9d560f6f2a68ab8b70b1c4f12e16fd2ec3b4f93b3b3c80b3f))
* **cli:** list --help first in empty-directory onboarding ([b556bf0](https://github.com/itaywol/lazyhand/commit/b556bf0fd948b876c80719e92fab1dacff9e7f8d10e9c3229ea73f525069f740))
* **install:** extract the Windows release archive with tar ([8a4dc84](https://github.com/itaywol/lazyhand/commit/8a4dc844c910c2a5682e43560d22a19a10f41c2e318a6a19124fa6a1e97fed7f))

## 0.1.0-beta.1 (2026-12-16)


### Features

* **ci-issue-triage:** enforce duplicate/spam close rules, security policy, and zero grants ([f0dd5fd](https://github.com/itaywol/lazyhand/commit/f0dd5fda35044487765b390385da0cf21f8f04eb0b395f62742c7b069cbc2208))
* **ci:** harden and automate issue-triage workflow with recommend/apply split ([f762090](https://github.com/itaywol/lazyhand/commit/f762090dd87ac2d82c399f4b06594314880f6191ab2770492f20af535131c668))
* **cli,starter:** raise openai-compat output cap and tighten evolve prompt ([f9424c7](https://github.com/itaywol/lazyhand/commit/f9424c79184c1939b567a712552d88488793b5ff57c4ecdbb5ac35f3b982c273))
* **format:** add actionable prompt front-matter error hints and note json in test spec ([9b6c1a5](https://github.com/itaywol/lazyhand/commit/9b6c1a5c566751dc7249f0538140f86e420ab228a9a10ae5d819e5624ee767c2))
* **format:** add compact sectioned spec, enriched capability docs, and actionable check errors ([da1ef49](https://github.com/itaywol/lazyhand/commit/da1ef49d0d9a64de0c03e4adfcb0d1f42e6fab4be4a55b7107589154f382d633))
* **format:** make unused prompt inputs an error, hint unterminated front matter, and clarify noul mocks ([f200fa3](https://github.com/itaywol/lazyhand/commit/f200fa382ca01bd05a405cf7a53ef7966fb1090a1ada4d74eb0aa26b18864fcd))
* generate agent prompts from the workflow ([b5cdc06](https://github.com/itaywol/lazyhand/commit/b5cdc062cfc1684cccdf6d9a909e96bdf0d2a9028d06c7439412432a2d64263c))
* promote Lazyhand-evolved CI issue triage example ([e6824f1](https://github.com/itaywol/lazyhand/commit/e6824f12fbda9ae11acaef458820bb45e239b190d268dca1790770a49dd19edc))
* prompt from config and accept a positional task ([f6098e4](https://github.com/itaywol/lazyhand/commit/f6098e494012f4aa38e4cfe248e6ce1554b49f113dd0e8fcbfb3d381b68859f2))
* publish prebuilt binaries on GitHub Releases ([c5b375a](https://github.com/itaywol/lazyhand/commit/c5b375a304e9085c469e3ee14e39a5106b846451990b59ce56d45fcd4d8162d2))
* **runtime,providers,format:** add json.array() and explain empty-table array schema errors ([12a0177](https://github.com/itaywol/lazyhand/commit/12a01770e9e2630fbdcfed521645c8df78bf171273ce2fd05fd92a9b9cf49cf3))
* **runtime,providers,telemetry:** record redacted truncated turn excerpts on TurnFinish::Length ([8379e5c](https://github.com/itaywol/lazyhand/commit/8379e5cf41ca3677a6da89e4f27ebb6df6ffc2e539200ff2a44ab6a272e94da2))
* **runtime:** add agent workflow opener, disable full spec for agents, and enforce boolean noul mocks ([73ab932](https://github.com/itaywol/lazyhand/commit/73ab932b5e70e56ac184cc3d084d0d72bcfdbba1137965cdfbb3662111dc112c))
* **runtime:** add drafts.check/test, sectioned introspect.spec, and prompt size telemetry ([ed66e5e](https://github.com/itaywol/lazyhand/commit/ed66e5e843db1a56fab36fdbb58613316e892a8dd3385843130e389d25fa574e))
* **runtime:** verify workflow.main by loading chunk, expose json in tests, and report draft loadability ([26d3a6c](https://github.com/itaywol/lazyhand/commit/26d3a6c5a62777e4aa92010fae7d2e8c5efb621f4a6c86539189712c19cd8815))
* **starter:** frame evolve sandbox, run single draft pass, and bound evolve/repair budgets ([8884b6f](https://github.com/itaywol/lazyhand/commit/8884b6fe1447898456b255c4ff18eae56cea352e97e2ae0c1fbd69055161d8c8))
* **starter:** gate drafts on independent acceptance criteria and bounded semantic repair ([c3a5547](https://github.com/itaywol/lazyhand/commit/c3a55471e106e94f2a5949c5a8cc8d87d0a7e39fb8892a24819ec7033b349510))
* **starter:** run tests alongside loadable check errors and guarantee a test-repair round ([8267a99](https://github.com/itaywol/lazyhand/commit/8267a999a6d2d9fd11da48957dfb80b00946c1fda4de1a50c809515b8c4d7787))
* **starter:** self-validating evolve, sectioned spec, intent routing, and adjustable limits ([170ee93](https://github.com/itaywol/lazyhand/commit/170ee936ea9592bb3dffc874c5a73a1427f66b528d915cd96a37b00465af01e2))
* **starter:** validate drafts with repairs, intent routing, and adjustable budgets ([4f648ea](https://github.com/itaywol/lazyhand/commit/4f648ea4fb46dca5e6b3ee07743ef554e1d290568810d6af986e296c7adcc371))


### Bug Fixes

* fail on agent limit stops; provider-safe tool names ([315ec93](https://github.com/itaywol/lazyhand/commit/315ec93292cd52b0b1d66568477af839b656e2cf5071957aa385cdac28b86449))
* fail the run when an agent stops on max_steps or max_tokens ([719def4](https://github.com/itaywol/lazyhand/commit/719def4427db91beacf939e09e524ce17f88ff58fb50f980848edfafe8ff0977))
* fill the only workflow input from a positional value ([01eda83](https://github.com/itaywol/lazyhand/commit/01eda83580c3c647653b7c95bef116157b9306b31b6a7ba003ff3954cea4d526))
* keep traces when Lua and capability calls fail ([a2e17ba](https://github.com/itaywol/lazyhand/commit/a2e17ba90493b0229387e6e1e7889a6ca8e3c73066090597f81f041d2da669bf))
* load scripted approval channels instead of denying ([375f71f](https://github.com/itaywol/lazyhand/commit/375f71f1bbb8304280702fb2c1935a7f62c8eb000150c01307213af827be7743))
* make starter evolution recoverable and expose model effort and usage ([#24](https://github.com/itaywol/lazyhand/issues/24)) ([89fc8ea](https://github.com/itaywol/lazyhand/commit/89fc8ea4aecddb61af9aa4121ab12f011357347d25b9bd75d5bb5aeadc9c6737))
* **runtime:** count omitted usage estimates separately from provider totals ([8d15b92](https://github.com/itaywol/lazyhand/commit/8d15b92b585e278c8f9f79dd3d02eebe59eb7bc51f45f47b1593cbacc5a9eedf))
* **runtime:** reserve estimated message and tool input before each agent turn ([86d8b31](https://github.com/itaywol/lazyhand/commit/86d8b314b16eb14ff1255410172da87a5ada8a253662f745ea06e7ba74b0d188))
* send provider-safe tool names from the openai-compat provider ([e143724](https://github.com/itaywol/lazyhand/commit/e143724276914cba212f818215ce007b7a97fa314c1865f3bd0620afa7c81f85))
* slim agent briefs and name the evolve parent ([6b98ca3](https://github.com/itaywol/lazyhand/commit/6b98ca3e84d43a08383063cc9a438dafa9c2712720d4ff99e5ab007d71e50539))
* **starter:** ground generated decisions and revalidate writes after malformed summaries ([59a2232](https://github.com/itaywol/lazyhand/commit/59a223284ecc71ae3029a161695c67cfcf442ef4f87636dbbe3f984cb3343f40))
* **starter:** track acceptance repairs and include related drafts in joint review feedback ([03a84d7](https://github.com/itaywol/lazyhand/commit/03a84d716b36a3b5c5e957c88b5629462a60a5c1b0efb392658b75fbb43dc5c6))
