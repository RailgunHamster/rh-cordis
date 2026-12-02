use rh_cordis::*;
use std::sync::Arc;
struct Greeting(Manifest);
impl Plugin for Greeting {
    fn manifest(&self) -> &Manifest {
        &self.0
    }
    fn activate(&self, ctx: &mut Context<'_>) -> Result<()> {
        ctx.provide("greeting", String::from("hello"))
    }
}
fn main() -> Result<()> {
    let mut manifest = Manifest::new("demo", Version::new(1, 0, 0));
    manifest.provides.push(Offer {
        id: "greeting".into(),
        version: Version::new(1, 0, 0),
        multi: false,
    });
    let mut runtime = Runtime::default();
    runtime.mount(Arc::new(Greeting(manifest)))?;
    println!(
        "{}",
        runtime
            .client()
            .bind("greeting", VersionReq::STAR)
            .with::<String, _>(|s| Ok(s.clone()))?
    );
    Ok(())
}
