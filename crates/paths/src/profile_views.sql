-- Read-only columns for browsing a profile. Nested values remain JSON text.

CREATE VIEW session_records AS
WITH records AS (
    SELECT CASE WHEN record.type = 'object' THEN record.value END AS object
    FROM sessions AS source, json_each(CASE WHEN json_valid(source.payload) THEN source.payload END, '$.session') AS record
    WHERE record.type = 'object'
)
SELECT json_extract(object, '$.id') AS "id",
       json_extract(object, '$.name') AS "name",
       json_extract(object, '$.host') AS "host",
       json_extract(object, '$.user') AS "username",
       json_extract(object, '$.port') AS "port",
       coalesce(json_extract(object, '$.kind'), 'ssh') AS "kind",
       json_extract(object, '$.folder') AS "folder",
       json_extract(object, '$.manual_order') AS "manual_order",
       json_extract(object, '$.environment') AS "environment",
       json_extract(object, '$.notes') AS "notes",
       json_extract(object, '$.credential') AS "credential_id",
       coalesce(json_extract(object, '$.favorite'), 0) AS "favorite",
       json_extract(object, '$.jump') AS "jump",
       json_extract(object, '$.identity_file') AS "identity_file",
       json_extract(object, '$.ssh') AS "ssh",
       json_extract(object, '$.serial') AS "serial",
       json_extract(object, '$.desktop') AS "desktop",
       json_extract(object, '$.working_dir') AS "working_dir",
       json_extract(object, '$.shell') AS "shell",
       json_extract(object, '$.wsl_distro') AS "wsl_distro",
       json_extract(object, '$.log') AS "log"
FROM records;

CREATE VIEW session_folders AS
WITH records AS (
    SELECT CASE WHEN record.type = 'object' THEN record.value END AS object
    FROM sessions AS source, json_each(CASE WHEN json_valid(source.payload) THEN source.payload END, '$.folder') AS record
    WHERE record.type = 'object'
)
SELECT json_extract(object, '$.id') AS "id",
       json_extract(object, '$.explicit') AS "explicit",
       json_extract(object, '$.path') AS "path"
FROM records;

CREATE VIEW credential_records AS
WITH records AS (
    SELECT CASE WHEN record.type = 'object' THEN record.value END AS object
    FROM credentials AS source, json_each(CASE WHEN json_valid(source.payload) THEN source.payload END, '$.credentials') AS record
    WHERE record.type = 'object'
)
SELECT json_extract(object, '$.id') AS "id",
       json_extract(object, '$.label') AS "label",
       coalesce(json_extract(object, '$.kind'), 'password') AS "kind",
       json_extract(object, '$.provider') AS "provider",
       coalesce(json_extract(object, '$.require_presence'), 0) AS "require_presence"
FROM records;

CREATE VIEW tunnel_records AS
WITH records AS (
    SELECT CASE WHEN record.type = 'object' THEN record.value END AS object
    FROM tunnels AS source, json_each(CASE WHEN json_valid(source.payload) THEN source.payload END) AS record
    WHERE record.type = 'object'
)
SELECT json_extract(object, '$.id') AS "id",
       json_extract(object, '$.name') AS "name",
       json_extract(object, '$.kind') AS "kind",
       coalesce(json_extract(object, '$.bind_host'), '127.0.0.1') AS "bind_host",
       json_extract(object, '$.bind_port') AS "bind_port",
       json_extract(object, '$.target_host') AS "target_host",
       json_extract(object, '$.target_port') AS "target_port",
       json_extract(object, '$.group') AS "group_name",
       coalesce(json_extract(object, '$.allow_lan'), 0) AS "allow_lan",
       coalesce(json_extract(object, '$.autostart'), 0) AS "autostart",
       json_extract(object, '$.via.session') AS "session_id",
       json_extract(object, '$.via.ssh.destination') AS "ssh_destination",
       json_extract(object, '$.via') AS "via"
FROM records;

CREATE VIEW window_geometry_record AS
WITH records AS (SELECT CASE WHEN json_valid(source.payload) THEN source.payload END AS object FROM window_geometry AS source)
SELECT json_extract(object, '$.x') AS "x",
       json_extract(object, '$.y') AS "y",
       json_extract(object, '$.width') AS "width",
       json_extract(object, '$.height') AS "height",
       json_extract(object, '$.mode') AS "mode",
       json_extract(object, '$.display') AS "display"
FROM records WHERE object IS NOT NULL;

CREATE VIEW update_state_record AS
WITH records AS (SELECT CASE WHEN json_valid(source.payload) THEN source.payload END AS object FROM update_state AS source)
SELECT json_extract(object, '$.consent') AS "consent",
       json_extract(object, '$.frequency') AS "frequency",
       json_extract(object, '$.include_previews') AS "include_previews",
       json_extract(object, '$.previews_set') AS "previews_set",
       json_extract(object, '$.auto_download') AS "auto_download",
       json_extract(object, '$.launches') AS "launches",
       json_extract(object, '$.schedule') AS "schedule",
       json_extract(object, '$.decisions') AS "decisions",
       json_extract(object, '$.newest_seen[0]') AS "newest_seen_at",
       json_extract(object, '$.newest_seen[1]') AS "newest_seen_version",
       json_extract(object, '$.last_result') AS "last_result",
       json_extract(object, '$.offer') AS "offer",
       json_extract(object, '$.build_notice_at') AS "build_notice_at"
FROM records WHERE object IS NOT NULL;

CREATE VIEW setting_records AS
SELECT field.key AS name, field.type AS value_type, field.value AS value
FROM settings, json_each(CASE WHEN json_valid(payload) THEN payload END) AS field;

CREATE VIEW rdp_security_records AS
SELECT field.key AS host_and_port, field.value AS security_state
FROM rdp_security, json_each(CASE WHEN json_valid(payload) THEN payload END) AS field;
