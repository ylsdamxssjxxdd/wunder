SELECT page.device_id, COALESCE(shadow.revision, 0), (
    SELECT COUNT(*) FROM user_session_devices binding
    WHERE binding.device_id = page.device_id AND (
        EXISTS (
            SELECT 1 FROM user_tokens access_token
            WHERE access_token.family_id = binding.family_id AND access_token.user_id = binding.user_id
              AND access_token.expires_at > page.now_s AND NOT EXISTS (
                  SELECT 1 FROM user_session_scopes scope
                  WHERE scope.user_id = access_token.user_id AND scope.session_scope = access_token.session_scope
                    AND scope.last_login_at > access_token.created_at + 0.000001
              )
        ) OR EXISTS (
            SELECT 1 FROM user_refresh_tokens refresh_token
            WHERE refresh_token.family_id = binding.family_id AND refresh_token.user_id = binding.user_id
              AND NOT refresh_token.revoked AND refresh_token.expires_at > page.now_s AND NOT EXISTS (
                  SELECT 1 FROM user_session_scopes scope
                  WHERE scope.user_id = refresh_token.user_id AND scope.session_scope = refresh_token.session_scope
                    AND scope.last_login_at > refresh_token.created_at + 0.000001
              )
        )
    )
) AS active_sessions
FROM page LEFT JOIN interlink_node_shadows shadow ON shadow.device_id = page.device_id
