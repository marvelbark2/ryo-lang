prelude assets

# Files that go with the application (§14.9). T-HT-05 binds it.

# That `name` is a literal and names a file is checked before the program runs,
# by a pass of T-HT-05 (SFI-79). So nothing is left to fail here.
/// Where the browser finds a file of the assets directory. The address changes
/// with the contents of the file, so a browser may keep what it has for good.
fn asset(name: str) -> Path
    effects none
    errors none
    native std_assets_asset
