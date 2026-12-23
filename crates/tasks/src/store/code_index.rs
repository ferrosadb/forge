//! Single-user Forge index. Each generation publishes its head after all rows succeed.
use super::*;
pub struct CodeIndex(TaskStore);
const PUT:&str="INSERT INTO agent_memory.forge_code_v1 (workspace, generation, symbol, payload) VALUES (?, ?, ?, ?) USING TTL 2592000";
const GET:&str="SELECT payload FROM agent_memory.forge_code_v1 WHERE workspace=? AND generation=? AND symbol=?";

const CREATE: &str = "CREATE TABLE IF NOT EXISTS agent_memory.forge_code_v1 (workspace text, generation text, symbol text, payload text, PRIMARY KEY ((workspace, generation, symbol)))";
const PUBLISH: &str = "INSERT INTO agent_memory.forge_code_v1 (workspace,generation,symbol,payload) VALUES (?, 'head', '@current', ?) USING TTL 2505600";
impl CodeIndex {
    pub fn open() -> Result<Self> {
        let target = crate::resolve_board_target(None)?;
        Ok(Self(TaskStore::connect_raw(&target, None)?))
    }
    pub fn publish(
        &self,
        workspace: &str,
        rows: impl Iterator<Item = Result<(String, String)>>,
        metadata: impl FnOnce() -> String,
    ) -> Result<String> {
        let db = &self.0;
        let generation = Uuid::new_v4().to_string();
        let create = !db
            .present_board_tables()?
            .iter()
            .any(|n| n == "forge_code_v1");
        db.rt.block_on(async {
            if create {
                db.session.query_unpaged(CREATE, ()).await?;
            }
            let put = db.session.prepare(PUT).await?;
            let version = generation.as_str();
            futures_util::stream::iter(rows)
                .try_for_each_concurrent(16, |(name, value)| {
                    let put = &put;
                    async move {
                        db.session
                            .execute_unpaged(put, (workspace, version, name, value))
                            .await?;
                        Ok(())
                    }
                })
                .await?;
            db.session
                .execute_unpaged(&put, (workspace, version, "@metadata", metadata()))
                .await?;
            db.session
                .query_unpaged(PUBLISH, (workspace, version))
                .await?;
            Ok(generation)
        })
    }
    pub fn get(&self, workspace: &str, generation: &str, name: &str) -> Result<Option<String>> {
        let db = &self.0;
        if generation == "head"
            && !db
                .present_board_tables()?
                .iter()
                .any(|n| n == "forge_code_v1")
        {
            return Ok(None);
        }
        let result = db
            .rt
            .block_on(db.session.query_unpaged(GET, (workspace, generation, name)))?
            .into_rows_result()?;
        Ok(result.maybe_first_row::<(String,)>()?.map(|(value,)| value))
    }
}
