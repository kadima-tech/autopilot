//! Forgetting an OAuth MCP server's sign-in. Port of `forgetMcpOAuth` in
//! `apps/api/src/domain/mcp-oauth.ts`; the sign-in itself (discovery,
//! registration, PKCE, the callback and token renewal) stays in TypeScript,
//! which still calls its own copy.

use autopilot_contracts::project_mcps::project_mcp_oauth_key;
use sqlx::PgConnection;

use crate::domain::configuration::delete_project_value;

/// The stored tokens and registration are removed, and the server waits for a sign-in.
pub async fn forget_mcp_oauth(tx: &mut PgConnection, project_id: &str, mcp_id: &str) -> sqlx::Result<()> {
    sqlx::query("delete from project_mcp_oauth_flows where mcp_id = $1 and project_id = $2")
        .bind(mcp_id)
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
    delete_project_value(tx, project_id, &project_mcp_oauth_key(mcp_id)).await?;
    sqlx::query(
        "update project_mcp_servers
            set oauth_connected = false, oauth_error = null, oauth_expires_at = null, updated_at = now()
          where id = $1 and project_id = $2",
    )
    .bind(mcp_id)
    .bind(project_id)
    .execute(&mut *tx)
    .await?;
    Ok(())
}
