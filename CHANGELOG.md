# Changelog

## [0.2.0-beta.8](https://github.com/audmbag/opendb/compare/v0.2.0-beta.7...v0.2.0-beta.8) (2026-12-31)


### Bug Fixes

* **desktop:** say what happens during a change of version from the first run ([066524b](https://github.com/audmbag/opendb/commit/066524b6b4e734a64a2a38fe3bc15bf0960806ea))
* **macos:** install the command on a Mac ([fc6743e](https://github.com/audmbag/opendb/commit/fc6743ee7fc8648794f55ab819822c846c3a1d15))
* **macos:** open the disk image without a license to accept ([140ef93](https://github.com/audmbag/opendb/commit/140ef93f0b3ecf3703520a2fabefcfe9290ef474))
* **macos:** remove the cookies of the desktop app with uninstall --purge ([179ad49](https://github.com/audmbag/opendb/commit/179ad49f8adcd39f45ed91e915e774c13fb92f42))
* **macos:** speak the language of the Mac in the desktop app ([ddadada](https://github.com/audmbag/opendb/commit/ddadada174471a2a9a2b25ebc80ac937d709fa34))
* **sql-editor:** show the help of the shortcuts whole or not at all ([d65cf98](https://github.com/audmbag/opendb/commit/d65cf98fba8a1bfe6e09538ebcb904a40c1fb3d9))
* **windows:** remove the files the previous versions of the desktop app leave behind ([5aa6cf3](https://github.com/audmbag/opendb/commit/5aa6cf306e1ac3ca970b2bd0c8e93acae96e7c79))
* **windows:** say how to start an SSH agent when none runs ([9efa98b](https://github.com/audmbag/opendb/commit/9efa98bc2508cd1666c8b08f067df52f496eed99))

## [0.2.0-beta.7](https://github.com/audmbag/opendb/compare/v0.2.0-beta.6...v0.2.0-beta.7) (2026-12-27)


### Bug Fixes

* **agent:** wait for the approval of the user before an INSERT ([8decac1](https://github.com/audmbag/opendb/commit/8decac157b679951d0aef81c2994bb02598d15f8))
* **desktop:** fit the first window in the screen, and say what happens during an update ([a0820e6](https://github.com/audmbag/opendb/commit/a0820e6cea707792331696207dde81e870708d08))
* import a CSV file into the open table, and show texts whole on a small screen ([3405d32](https://github.com/audmbag/opendb/commit/3405d3295dc28a6db408c06ae6c61a3aae3fa071))
* **windows:** keep the installation when the same version is installed again ([e3069d9](https://github.com/audmbag/opendb/commit/e3069d92f0744863bb3db4eb635855c709ab1936))


### Performance Improvements

* **tables:** open the pages of a remote database with the schema already read ([9c62b25](https://github.com/audmbag/opendb/commit/9c62b253bb947e53f889820ff7a025446add0d35))

## [0.2.0-beta.6](https://github.com/audmbag/opendb/compare/v0.2.0-beta.5...v0.2.0-beta.6) (2026-12-21)


### Bug Fixes

* **desktop:** leave nothing of the old AppImage to the version it restarts on ([3654836](https://github.com/audmbag/opendb/commit/365483637375df158aad320391b15c43ecefc557))

## [0.2.0-beta.5](https://github.com/audmbag/opendb/compare/v0.2.0-beta.4...v0.2.0-beta.5) (2026-12-19)


### Bug Fixes

* **desktop:** run the programs of the system without the libraries of the AppImage ([c8aa13e](https://github.com/audmbag/opendb/commit/c8aa13e9bba975032a90435d088b255d0c5c35c0))
* **windows:** leave unused the import that only the installer of Unix needs ([d66de69](https://github.com/audmbag/opendb/commit/d66de69cb91332ba3f52c0b280f340dba8786bb4))

## [0.2.0-beta.4](https://github.com/audmbag/opendb/compare/v0.2.0-beta.3...v0.2.0-beta.4) (2026-12-18)


### Bug Fixes

* **desktop:** bring along a command that never said where it lives ([cec898a](https://github.com/audmbag/opendb/commit/cec898afec676bd95f8741db2431cd4a4f21ec07))
* **windows:** build again, and check Windows and macOS on every push ([d0781d3](https://github.com/audmbag/opendb/commit/d0781d34e7cfdd04475a98b822108a00914ae572))
* **windows:** leave the SSH agent socket unread without a warning ([95aa0b4](https://github.com/audmbag/opendb/commit/95aa0b48ad2f0f56956f3d3bd21c64a79f9e2786))

## [0.2.0-beta.3](https://github.com/audmbag/opendb/compare/v0.2.0-beta.2...v0.2.0-beta.3) (2026-12-18)


### Features

* keep the command and the desktop app at the same version ([af6b5e2](https://github.com/audmbag/opendb/commit/af6b5e2554b04033a6a2b50fc96ebb45f72f635a))
* start opendb serve on the next free port when 8000 is in use ([7f94b8b](https://github.com/audmbag/opendb/commit/7f94b8b9e0df11baec1c1700cca09f22fedc2fb0))

## [0.2.0-beta.2](https://github.com/audmbag/opendb/compare/v0.2.0-beta.1...v0.2.0-beta.2) (2026-12-18)


### Features

* desktop app, and `opendb desktop` to open or install it ([fd1b24d](https://github.com/audmbag/opendb/commit/fd1b24dfe5f6238cbbba25d5bfff5f72eac7f380))
* **desktop:** draw the bar of the window in the app ([6b7e234](https://github.com/audmbag/opendb/commit/6b7e234cf4fc6220a12c9ee28ed7bd2a7040adcb))
* **desktop:** keep the browser menu of a right click to fields and selected text ([b37faa7](https://github.com/audmbag/opendb/commit/b37faa78792fc59ea84be2dc6e4d44bf0d409f18))
* **desktop:** native dialogs, show exports in their folder, zoom and remembered window size ([c145b11](https://github.com/audmbag/opendb/commit/c145b119ee1587d76c8a75cdc84cd917aa23339b))
* rename, archive and delete a conversation from its header ([a1284ae](https://github.com/audmbag/opendb/commit/a1284ae6e21867c41417477fd64a46325013b32d))


### Bug Fixes

* show the error page of opendb when Inertia could not render it ([cc7d101](https://github.com/audmbag/opendb/commit/cc7d1014d50cba453d407b2dc2fc9125b585fd91))

## [0.2.0-beta.1](https://github.com/audmbag/opendb/compare/v0.1.0-beta.9...v0.2.0-beta.1) (2026-12-16)


### Features

* package opendb, with installers and a smoke test ([01d84b7](https://github.com/audmbag/opendb/commit/01d84b7bfacdcf00dc4af85ffc6e6a158f33ffe0))
* run as an installed opendb, with its data in ~/.opendb ([e918585](https://github.com/audmbag/opendb/commit/e918585a0c0b2d7592157995f531e0df5beaa81c))
* self-update, rollback and uninstall an installed opendb ([2315810](https://github.com/audmbag/opendb/commit/23158102c6eda84f563d394777b8078a536b9012))


### Bug Fixes

* **windows:** let opendb uninstall see whether opendb still runs ([2deb9f0](https://github.com/audmbag/opendb/commit/2deb9f05fa5f55904a5a47a9e2bfe9091e09035a))
* **windows:** remove opendb without overwriting a variable of PowerShell ([ff00800](https://github.com/audmbag/opendb/commit/ff00800b912db1cb02c0f8bfc6eac89e5e553d7b))


### Continuous Integration

* build and publish the binaries of each release ([07f3f18](https://github.com/audmbag/opendb/commit/07f3f180a432f3f301d10e5cb5312357164b0939))

## [0.1.0-beta.9](https://github.com/audmbag/opendb/compare/v0.1.0-beta.8...v0.1.0-beta.9) (2026-12-03)


### Bug Fixes

* **windows:** end opendb uninstall on success, without removing the files cmd still reads ([24daaf0](https://github.com/audmbag/opendb/commit/24daaf02e97cd92af6fda0a37b8c9263f30ff405))
* **windows:** give the exit code of a failed command to the program that runs opendb ([9f903a6](https://github.com/audmbag/opendb/commit/9f903a60732a747ded082e025193dfec14eb51db))

## [0.1.0-beta.8](https://github.com/audmbag/opendb/compare/v0.1.0-beta.7...v0.1.0-beta.8) (2026-12-03)


### Features

* **install:** remove opendb with opendb uninstall ([aaf275e](https://github.com/audmbag/opendb/commit/aaf275eaad8d87d3ae1aebd9c9c8f13a23d29959))


### Bug Fixes

* **ai:** answer a tool call the user rejects without a reason, instead of ending the turn ([5796c9f](https://github.com/audmbag/opendb/commit/5796c9f6047e0ada87ad60346589ad5323d57d2e))

## [0.1.0-beta.7](https://github.com/audmbag/opendb/compare/v0.1.0-beta.6...v0.1.0-beta.7) (2026-11-26)


### Features

* **charts:** download the charts as PNG ([90012a1](https://github.com/audmbag/opendb/commit/90012a1790972c83cdb8adcddd045647c69b3418))
* **commands:** open the projects with Ctrl+O and the palette from the sidebar ([29f3127](https://github.com/audmbag/opendb/commit/29f3127150cfe68639db05582e002dbadd023452))
* **console:** describe the query to write in a popover, on several lines ([bdd0a66](https://github.com/audmbag/opendb/commit/bdd0a66bc55b77402f01b33d7d0949f3b07052b5))
* **projects:** show a remote or SSH database in the status bar ([06c004a](https://github.com/audmbag/opendb/commit/06c004a6a1ce0256975fd6cb89753ffc5a0089dc))
* **tables:** design a new table with an assistant, and move columns by dragging them ([f6ccedc](https://github.com/audmbag/opendb/commit/f6ccedc5571240ff95c121e1284398b84e06f929))


### Bug Fixes

* **charts:** paint the bars with the color of their series ([a445a76](https://github.com/audmbag/opendb/commit/a445a76284595ca704ed3119ecf6b73e26c40ddd))
* **chat:** always title a conversation, even when the model answers nothing usable ([e10de9f](https://github.com/audmbag/opendb/commit/e10de9f4144e643a77e45902843460584fc05d64))
* **code-block:** highlight again a code that changes only in its middle ([1844497](https://github.com/audmbag/opendb/commit/184449767e09d2ddc524a98ef820f72da20a252c))
* **import:** accept the files the imports allow in the standalone binary ([3cb9144](https://github.com/audmbag/opendb/commit/3cb91449c33e09fd27a5cdeb03f9b39b72873ab0))
* **sql:** write the action after ON UPDATE in capitals ([2e0e3b4](https://github.com/audmbag/opendb/commit/2e0e3b4ad65df47e30940046319e88c690554340))


### Performance Improvements

* **database:** read remote schemas in one pass and keep them cached ([efc89a2](https://github.com/audmbag/opendb/commit/efc89a2e6fef2f50c9deb73293cb8f6b737a7929))

## [0.1.0-beta.6](https://github.com/audmbag/opendb/compare/v0.1.0-beta.5...v0.1.0-beta.6) (2026-11-23)


### Features

* **chat:** title the tab of the chat home and of a conversation ([fb6edbc](https://github.com/audmbag/opendb/commit/fb6edbc1f7e969d4aabe73608d94bc3cd8f803db))


### Bug Fixes

* **build:** give static-php-cli the token of GitHub Actions ([ccac70a](https://github.com/audmbag/opendb/commit/ccac70ac40d4d00e161b761c3d514f066afc4b98))
* **build:** keep the tag of FrankenPHP when fetching its sources ([b8c0727](https://github.com/audmbag/opendb/commit/b8c07277b7aafbb364fe94f79b200274b94e4c5f))
* **build:** name the macOS archive without a case in a command substitution ([f12fe37](https://github.com/audmbag/opendb/commit/f12fe37e8104d4d90dab4b40eaccd13ebb55cd16))
* **build:** silence nm for static-php-cli and fetch FrankenPHP next to a restored cache ([fc88dfb](https://github.com/audmbag/opendb/commit/fc88dfbc3565f582503cacfdfe57709314c74f7f))
* **chat:** send the message of the home page once the conversation is mounted for good ([ea3df32](https://github.com/audmbag/opendb/commit/ea3df32c2ab7b4da22f165fbbfd4e44db037645c))
* **menus:** show the destructive actions of the menus in red, the archiving of a conversation included ([e5b03c8](https://github.com/audmbag/opendb/commit/e5b03c806aa41748192bd5ea5f6a1566edf9afde))
* **release:** keep the headers of Homebrew out of the macOS Intel build ([dd43e92](https://github.com/audmbag/opendb/commit/dd43e929b54806a73df4a6138207f4c5e1d8085b))
* **release:** publish a release only once every job has succeeded ([0aa78c3](https://github.com/audmbag/opendb/commit/0aa78c3183f92805c6f1b0633c59d0e67edf23f5))
* **tables:** keep the header of the export list above its rows ([4a235f0](https://github.com/audmbag/opendb/commit/4a235f0218e2d44e54e633d4fda995ed8e6b0405))
* **toaster:** keep the open dialogs and menus open when a toast is pressed ([9de745f](https://github.com/audmbag/opendb/commit/9de745fd5215c03a3243d2ae6fea2d31354a4868))


### Performance Improvements

* **build:** read the classes of a first page from a few bundled files ([8b4bdd4](https://github.com/audmbag/opendb/commit/8b4bdd477c1e5dd5462bfbb44c9f597eb4b50fea))

## [0.1.0-beta.5](https://github.com/audmbag/opendb/compare/v0.1.0-beta.4...v0.1.0-beta.5) (2026-11-21)


### Bug Fixes

* **release:** make each beta the latest release once its files are online ([0a19275](https://github.com/audmbag/opendb/commit/0a19275a85d127f0dd8839563c84201ad98fe76c))

## [0.1.0-beta.4](https://github.com/audmbag/opendb/compare/v0.1.0-beta.3...v0.1.0-beta.4) (2026-11-21)


### Bug Fixes

* **build:** rebuild FrankenPHP so the binary embeds the current application ([cdddb0f](https://github.com/audmbag/opendb/commit/cdddb0f6ec1adf29ee1759f9f2fd2cbd362cda55))
* **chat:** draw the tables of the terminal without a carriage return on Windows ([60b73e6](https://github.com/audmbag/opendb/commit/60b73e638464805d194e34c269005d9a34d1fa89))
* **cloning:** keep copying the rows that follow a refused one ([8ac400f](https://github.com/audmbag/opendb/commit/8ac400fe22927d3be210c607a8046912cb98a325))
* **cloning:** size the chunks of a sqlite source built without dbstat ([58411b7](https://github.com/audmbag/opendb/commit/58411b77318eea12ad6f1696c0b90e97fec45bea))
* **windows:** remove the OPcache settings the package no longer reads ([e4e119e](https://github.com/audmbag/opendb/commit/e4e119e5c8963d9c0ef9b959a513c4b3cfc7ef7f))


### Performance Improvements

* **files:** load a folder of the picker when it is opened ([2322889](https://github.com/audmbag/opendb/commit/23228895a77658d5ae34de8b93b78f3b0bb461a6))
* **install:** write the database of an installed copy ahead in a log ([affc53a](https://github.com/audmbag/opendb/commit/affc53ad0e42ba22cec24485cac89f2ad6067cef))
* **windows:** stop compiling the scripts to disk ([0bd17fa](https://github.com/audmbag/opendb/commit/0bd17fafc6c46b69e63dd9b45c2a855c2207831d))

## [0.1.0-beta.3](https://github.com/audmbag/opendb/compare/v0.1.0-beta.1...v0.1.0-beta.3) (2026-11-21)

La version 0.1.0-beta.2 n'a pas été publiée : ses changements sont ici.


### Features

* **cloning:** anonymise on demand, suggest a separate target database ([5aa79a9](https://github.com/audmbag/opendb/commit/5aa79a97081192bc176f29b455ccf7214425ce1e))
* **cloning:** live progress, cancellation and elapsed time ([c3f315b](https://github.com/audmbag/opendb/commit/c3f315b8e2ca5554394ce5443e97a4db304cf79d))


### Bug Fixes

* **launcher:** run the artisan of OpenDB, not the one of the current folder ([2f1471b](https://github.com/audmbag/opendb/commit/2f1471b5fc21b83b348d4b1e4f21ca88a75def5d))
* **tables:** import QueryParams from where Wayfinder generates it ([978c324](https://github.com/audmbag/opendb/commit/978c324698631f116f6e48ab0b8d51e1dfa9cb48))
* **ui:** fit small laptop screens and high Windows scaling ([d78f2b0](https://github.com/audmbag/opendb/commit/d78f2b003f2dbebd50529561f4ee43117717c494))
* **windows:** install the Visual C++ runtime PHP needs, resolve the package path, faster unpacking ([ecda265](https://github.com/audmbag/opendb/commit/ecda26580704bfb56f374cd47637a44c7b216e77))
* **windows:** keep caches under the user folder, run commands without the help first ([4f9f715](https://github.com/audmbag/opendb/commit/4f9f715d5f090d21a880af2279ad008ade1c6bb5))


### Performance Improvements

* **cloning:** copy faster and keep the schema, values, keys and defaults ([bad77dc](https://github.com/audmbag/opendb/commit/bad77dc1db734ed03f23809f51de1442c14d32b3))
* **files:** list files without checking each one can be read ([c9522a0](https://github.com/audmbag/opendb/commit/c9522a06256d2dbd140e66504fb5cb25b1be1d84))
