use ed25519_dalek::{SigningKey, VerifyingKey};
use rh_cordis_packages::*;
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

const USAGE: &str = "cordis-pack keygen SECRET PUB | build ID PLATFORM VERSION FILE NEW_RELEASE_DIR SECRET [BASE...] | prepare ID PLATFORM RELEASE_DIR_OR_URL STORE PUB [BASE]";

fn keygen(secret: &Path, public: &Path) -> Result<()> {
    let key = SigningKey::generate(&mut rand_core::OsRng);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // Keep the secret recoverable if writing the public file fails.
    options.open(secret)?.write_all(&key.to_bytes())?;
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(public)?
        .write_all(key.verifying_key().as_bytes())?;
    Ok(())
}

fn source(location: &str) -> Result<Box<dyn Source>> {
    if location.starts_with("https://") || location.starts_with("http://") {
        #[cfg(feature = "http")]
        {
            return Ok(Box::new(Http(location.to_owned())));
        }
        #[cfg(not(feature = "http"))]
        {
            return Err("rebuild cordis-pack with --features http".into());
        }
    }
    Ok(Box::new(Directory(location.into())))
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, secret, public] if cmd == "keygen" => keygen(Path::new(secret), Path::new(public))?,
        [cmd, id, platform, version, artifact, release, secret, bases @ ..] if cmd == "build" => {
            let key = SigningKey::from_bytes(&fs::read(secret)?.as_slice().try_into()?);
            let target = ReleaseTarget {
                plugin: id,
                platform,
                version: version.parse()?,
            };
            let bases: Vec<PathBuf> = bases.iter().map(PathBuf::from).collect();
            let release = build(
                Path::new(release),
                target,
                &fs::read(artifact)?,
                &bases,
                80,
                &key,
            )?;
            println!(
                "{} {}: {} direct deltas",
                release.plugin,
                release.version,
                release.deltas.len()
            );
        }
        [cmd, id, platform, location, store, public, rest @ ..]
            if cmd == "prepare" && rest.len() <= 1 =>
        {
            let key = VerifyingKey::from_bytes(&fs::read(public)?.as_slice().try_into()?)?;
            let source = source(location)?;
            let base = rest.first().map(Path::new);
            let prepared = prepare(
                &*source,
                id,
                platform,
                &key,
                base,
                Path::new(store),
                DEFAULT_LIMIT,
            )?;
            println!("{:?} {}", prepared.transfer, prepared.path.display());
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}
