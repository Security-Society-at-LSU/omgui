use super::*;

impl Application {
    pub fn replace_extension(&self, manifest: Manifest, origin: Trust, revision: &str,
        approval: Option<&Approval>, transport: Box<dyn Transport>) -> Result<(), String> {
        if manifest.trust != origin { return Err("extension provenance mismatch".into()); }
        self.remove_extension(&manifest.id, Some(origin))?;
        self.install_extension(manifest, origin, revision, approval, transport)
    }

    pub fn uninstall_extension(&self, id: &str) -> Result<(), String> {
        self.remove_extension(id, None)
    }

    fn remove_extension(&self, id: &str, origin: Option<Trust>) -> Result<(), String> {
        self.with_orchestration(|runtime| {
            let entries = &mut runtime.state.interop.extensions.entries;
            let Some(index) = entries.iter().position(|entry| entry.manifest.id == id) else { return Ok(()); };
            if origin.is_some_and(|trust| trust != entries[index].manifest.trust) {
                return Err("cannot replace an extension from another origin".into());
            }
            let entry = Arc::make_mut(entries).remove(index);
            entry.deactivate(runtime)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::tests::transport;
    use serde_json::json;

    #[test]
    fn replacement_retires_old_grants_and_uninstall_releases_names() {
        let (_dir, app) = Application::test_local("local");
        let item = |owner: &str| serde_json::from_value::<Manifest>(json!({
            "manifest":1,"id":owner,"title":"Watch","version":"1","enabledByDefault":true,"trust":"imported",
            "entry":{"runtime":"js","main":"watch.ts"},"permissions":["sessions.read"],
            "contributes":{"gatedActions":[{"action":"watch.refresh","tiles":[],"surfaces":[]}]}
        })).unwrap();
        let grant = Approval { id: "watch".into(), version: "1".into(), revision: "1".into(), grants: vec![Capability::SessionsRead] };
        let first = Arc::default();
        app.replace_extension(item("watch"), Trust::Imported, "1", Some(&grant), transport(Arc::clone(&first), false)).unwrap();
        let list = || app.extension_rpc("watch", json!({"jsonrpc":"2.0","id":1,"method":"sessions.list","params":{}})).unwrap();
        assert!(list()["result"].is_array());
        app.replace_extension(item("watch"), Trust::Imported, "2", Some(&grant), transport(Arc::default(), false)).unwrap();
        assert_eq!(*first.locked(), ["enabled", "disabled"]);
        assert!(list().get("error").is_some());
        assert!(app.replace_extension(item("other"), Trust::Imported, "1", None, transport(Arc::default(), false)).is_err());
        app.uninstall_extension("watch").unwrap();
        app.replace_extension(item("other"), Trust::Imported, "1", None, transport(Arc::default(), false)).unwrap();
        assert!(app.extension_manifest("watch").is_err());
    }
}
