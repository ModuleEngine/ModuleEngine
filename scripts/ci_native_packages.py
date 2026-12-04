"""Synchronize stock package wiring without adding a tool to the Cargo build."""
import argparse
import json
from pathlib import Path
import re
import sys


ROOT = Path(__file__).resolve().parent.parent
SOURCE = "scripts/native-packages.json"
GENERATOR = "scripts/ci_native_packages.py"


def declaration(name, values):
    return f"{name} = {json.dumps(values)}"


def crate(package):
    return package.replace("-", "_")


def region(text, name, generated, comment="#"):
    start = f"{comment} BEGIN native packages: {name}\n"
    end = f"{comment} END native packages: {name}\n"
    if text.count(start) != 1 or text.count(end) != 1:
        raise ValueError(f"Expected one generated region: {name}")
    before, _, rest = text.partition(start)
    _, separator, after = rest.partition(end)
    if not separator:
        raise ValueError(f"End of generated region precedes start: {name}")
    return before + start + "\n".join(generated) + "\n" + end + after


def game_dependencies(games, editor=False):
    lines = []
    for row in games:
        game = row["game"]
        authoring = game["authoring"]
        packages = [(game["package"], game["directory"])]
        if editor and "package" in authoring:
            packages.append((authoring["package"], authoring["directory"]))
        ui = ', features = ["ui"]' if editor else ""
        for package, directory in packages:
            lines.append(f'{package} = {{ path = "../{directory}"{ui}, optional = true }}')
    return lines


def cargo_features(rows, games):
    game_features = [row["feature"] for row in games if row.get("editor_default")]
    editor = [declaration("default", [row["feature"] for row in rows if row.get("editor_default")])]
    composition = [declaration("default", game_features)]
    player = []
    verifiable = []
    for row in games:
        feature = row["feature"]
        game = row["game"]
        editor.append(declaration(feature, [f"module-engine-editor-composition/{feature}"]))
        packages = [f'dep:{game["package"]}']
        authoring = game["authoring"]
        if "package" in authoring:
            packages.append(f'dep:{authoring["package"]}')
        composition.append(declaration(feature, [*packages, f"module-engine-player/{feature}"]))
        if authoring.get("verification"):
            verifiable.append(f'{authoring.get("package", game["package"])}?/verification')
    composition.append(declaration("verification", verifiable))
    for row in rows:
        feature = row["feature"]
        values = [f'dep:{row["game"]["package"]}'] if "game" in row else row["player"]
        if feature == "ui":
            values = [*values, *(f'{item["game"]["package"]}?/ui' for item in games)]
        player.append(declaration(feature, values))
    return editor, composition, player


def player_table(rows):
    lines = ["pub const KNOWN_NATIVE_FEATURES: &[&str] = &["]
    lines.extend(f'    "{row["feature"]}",' for row in rows)
    lines += ["];", "", "pub(crate) const COMPILED_NATIVE_FEATURES: &[&str] = &["]
    for row in rows:
        feature = row["feature"]
        lines += [f'    #[cfg(feature = "{feature}")]', f'    "{feature}",']
    lines += [
        "];", "",
        "type NativeInstaller = fn(&mut InstallContext<'_>, &str) -> Result<(), String>;",
        "#[rustfmt::skip]",
        "const NATIVE_INSTALLERS: &[(&str, NativeInstaller)] = &[",
    ]
    library_rows = []
    positions = {row["feature"]: i for i, row in enumerate(rows)}
    for row in sorted(rows, key=lambda item: (positions[item.get("install_before", item["feature"])],
                                               "install_before" not in item)):
        feature = row["feature"]
        if game := row.get("game"):
            source = crate(game["package"])
            lines += [
                f'    #[cfg(feature = "{feature}")]',
                f'    ("{feature}", |context, feature| {{',
                "        context.install_gameplay(",
                "            feature,",
                f'            {source}::{game["manifest"]},',
                f"            {source}::install,",
                "        )?;",
                '        #[cfg(feature = "ui")]',
                f'        context.install_presentation({source}::ui::install)?;',
                "        Ok(())",
                "    }),",
            ]
            if "library_package" in game:
                library_rows.append((feature, source, game["library_package"]))
        elif adapter := row.get("adapter"):
            lines += [
                f'    #[cfg(feature = "{feature}")]',
                f'    ("{feature}", |context, feature| context.{adapter}(feature)),',
            ]
    lines += [
        "];", "",
        "pub(crate) fn linked_libraries() -> impl Iterator<Item = crate::capabilities::LinkedLibrary> {",
        "    type Provider = fn() -> Vec<crate::capabilities::LinkedLibrary>;",
        "    const PROVIDERS: &[Provider] = &[",
    ]
    for feature, source, package in library_rows:
        lines += [
            f'        #[cfg(feature = "{feature}")]',
            "        || {",
            f"            {source}::library_capabilities()",
            "                .into_iter()",
            "                .map(|library| crate::capabilities::LinkedLibrary {",
            "                    id: library.id,",
            "                    label: library.label,",
            "                    purpose: library.purpose,",
            "                    gameplay: library.gameplay,",
            f'                    package: "{package}",',
            f"                    version: {source}::library_package_version(),",
            "                })",
            "                .collect()",
            "        },",
        ]
    return lines + ["    ];", "    PROVIDERS.iter().flat_map(|provider| provider())", "}"]


def authoring_table(games):
    exports, installers = [], []
    for row in games:
        feature = row["feature"]
        game = row["game"]
        authoring = game["authoring"]
        cfg = f'feature = "{feature}"'
        runtime_alias = game.get("alias", crate(feature))
        exports.append((crate(game["package"]), runtime_alias, cfg))
        alias = authoring.get("alias", runtime_alias)
        if "package" in authoring or alias != runtime_alias:
            exports.append((crate(authoring.get("package", game["package"])), alias, cfg))
        diagnostic = json.dumps(authoring["diagnostic"])
        if fallback := authoring.get("without_physics"):
            installers += [
                f'    #[cfg(all({cfg}, feature = "rapier-physics"))]',
                "    (",
                f'        {alias}::{authoring["install"]},',
                f"        {diagnostic},",
                "    ),",
                f'    #[cfg(all({cfg}, not(feature = "rapier-physics")))]',
                "    (",
                f"        {alias}::{fallback},",
                f"        {diagnostic},",
                "    ),",
            ]
        else:
            installers += [f"    #[cfg({cfg})]", f'    ({alias}::{authoring["install"]}, {diagnostic}),']
    aliases = [alias for _, alias, _ in exports]
    if len(aliases) != len(set(aliases)) or not all(re.fullmatch("[A-Za-z_][A-Za-z0-9_]*", alias) for alias in aliases):
        raise ValueError("Stock games must have unique Rust aliases")
    lines = [line for source, alias, cfg in sorted(exports)
             for line in (f"#[cfg({cfg})]", f"pub use {source} as {alias};")]
    return lines + [
        "", "type AuthoringInstaller = fn(&mut AuthoringRegistry) -> Result<(), String>;",
        "#[rustfmt::skip]",
        "const STOCK_AUTHORING: &[(AuthoringInstaller, &str)] = &[",
        *installers, "];",
    ]


def outputs(root):
    rows = json.loads((root / SOURCE).read_text(encoding="utf-8"))
    features = [row["feature"] for row in rows]
    if len(features) != len(set(features)) or not all(re.fullmatch("[a-z][a-z0-9-]*", name) for name in features):
        raise ValueError("Stock features must have unique Cargo identifiers")
    games = [row for row in rows if "game" in row]
    editor, composition, player = cargo_features(rows, games)
    game_features = ", ".join(f'feature = "{row["feature"]}"' for row in games)
    regions = {
        "crates/editor/Cargo.toml": [("games", editor, "#")],
        "crates/editor-composition/Cargo.toml": [
            ("games", composition, "#"),
            ("game dependencies", game_dependencies(games, editor=True), "#"),
        ],
        "crates/player/Cargo.toml": [
            ("features", player, "#"),
            ("game dependencies", game_dependencies(games), "#"),
        ],
        "crates/player/src/install.rs": [
            ("player table", player_table(rows), "//"),
            ("game adapter gate", [f"#[cfg(any({game_features}))]"], "//"),
        ],
        "crates/editor-composition/src/lib.rs": [("editor table", authoring_table(games), "//")],
    }
    for name, sections in regions.items():
        before = (root / name).read_text(encoding="utf-8")
        after = before
        for region_name, lines, comment in sections:
            after = region(after, region_name, lines, comment)
        yield name, before, after


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Fail when checked-in Rust or Cargo wiring differs")
    args = parser.parse_args(argv)
    try:
        updates = [(name, after) for name, before, after in outputs(ROOT) if before != after]
        if args.check:
            for name, _ in updates:
                print(f"{name} differs from {SOURCE}. Run python {GENERATOR}.", file=sys.stderr)
            return int(bool(updates))
        for name, after in updates:
            (ROOT / name).write_bytes(after.encode("utf-8"))
    except (OSError, ValueError, KeyError) as error:
        print(f"Native packages: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
