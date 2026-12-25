#[path = "../../scripts/build-stamp.rs"]
mod build_stamp;
#[path = "../../scripts/windows-resource.rs"]
mod windows_resource;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    build_stamp::emit();
    windows_resource::embed("inboxctl", "Aplos Mail CLI")
}
