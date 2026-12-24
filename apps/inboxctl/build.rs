#[path = "../../scripts/windows-resource.rs"]
mod windows_resource;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    windows_resource::embed("inboxctl", "Aplos Mail CLI")
}
