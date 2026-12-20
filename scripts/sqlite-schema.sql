-- Canonical SQLite DDL (schema version 5) executed directly by `musicdb::Library::export_sqlite`.
-- Also defines the relational table and column layout mirrored 1:1 by `musicdb::LibraryExport` / JSON export.
-- Verified against every `*Row` struct by `tests/sqlite_schema.rs`.
-- Bump `EXPORT_SCHEMA_VERSION` (and `PRAGMA user_version` below) on any breaking DDL change.

PRAGMA user_version = 5;

-- Tables

CREATE TABLE library_metadata (
    persistent_id TEXT PRIMARY KEY NOT NULL,
    itunes_persistent_id TEXT,
    revision_hash TEXT NOT NULL,
    file_size INTEGER NOT NULL,
    app_version TEXT NOT NULL,
    format_major_version INTEGER NOT NULL,
    format_minor_version INTEGER NOT NULL,
    library_domain_raw INTEGER NOT NULL,
    library_domain TEXT NOT NULL,
    hsma_count INTEGER NOT NULL,
    declared_track_count INTEGER NOT NULL,
    declared_album_count INTEGER NOT NULL,
    declared_artist_count INTEGER NOT NULL,
    declared_playlist_count INTEGER NOT NULL,
    timezone_offset_seconds INTEGER NOT NULL,
    active_account_id INTEGER,
    cloud_library_account_id INTEGER,
    store_account_id INTEGER,
    date_modified_utc TEXT,
    cloud_library_state_raw INTEGER,
    cloud_library_state TEXT,
    date_cloud_synced_utc TEXT,
    cloud_database_revision INTEGER,
    date_cloud_purchase_history_modified_utc TEXT,
    date_account_lease_expires_utc TEXT,
    date_cloud_library_lease_expires_utc TEXT,
    cloud_sync_schema_version INTEGER,
    local_schema_version INTEGER,
    cloud_library_id TEXT,
    cloud_sync_session_id TEXT,
    show_song_list_checkboxes INTEGER,
    keep_media_folder_organized INTEGER,
    copy_files_to_media_folder INTEGER,
    media_folder_uri TEXT,
    media_folder_path TEXT,
    imported_itl_path TEXT,
    songs_view_as TEXT,
    songs_sort_field TEXT,
    songs_sort_ascending INTEGER
);

CREATE TABLE songs_visible_columns (
    position INTEGER PRIMARY KEY NOT NULL,
    column_name TEXT NOT NULL
);

CREATE TABLE albums (
    persistent_id TEXT PRIMARY KEY NOT NULL,
    itunes_persistent_id TEXT,
    first_track_persistent_id TEXT,
    title TEXT,
    artist TEXT,
    album_artist TEXT,
    cloud_album_id TEXT,
    editorial_notes TEXT,
    catalog_genre TEXT,
    motion_artwork_url TEXT,
    motion_preview_frame_url TEXT,
    motion_artwork_token TEXT,
    is_compilation INTEGER NOT NULL,
    season_number INTEGER,
    playlist_only INTEGER NOT NULL,
    catalog_album_type_raw INTEGER NOT NULL,
    catalog_album_type TEXT NOT NULL,
    star_rating INTEGER NOT NULL,
    stars INTEGER NOT NULL,
    star_rating_is_computed INTEGER NOT NULL,
    suggestion_flag_raw INTEGER NOT NULL,
    suggestion_flag TEXT NOT NULL,
    suggestion_locally_modified INTEGER NOT NULL,
    date_suggestion_flag_modified_utc TEXT,
    date_last_played_utc TEXT,
    date_cloud_synced_utc TEXT,
    date_released_utc TEXT,
    apple_music_store_album_id INTEGER
);

CREATE TABLE artists (
    persistent_id TEXT PRIMARY KEY NOT NULL,
    itunes_persistent_id TEXT,
    name TEXT,
    sort_name TEXT,
    cloud_artist_id TEXT,
    playlist_only INTEGER NOT NULL,
    suggestion_flag_raw INTEGER NOT NULL,
    suggestion_flag TEXT NOT NULL,
    suggestion_locally_modified INTEGER NOT NULL,
    date_suggestion_flag_modified_utc TEXT,
    date_cloud_synced_utc TEXT,
    apple_music_store_artist_id INTEGER,
    artwork_uuid TEXT,
    artwork_source_kind INTEGER,
    artwork_cache_state INTEGER,
    artwork_size_kind INTEGER,
    artwork_image_format_raw INTEGER,
    artwork_image_format TEXT,
    artwork_url TEXT
);

CREATE TABLE tracks (
    persistent_id TEXT PRIMARY KEY NOT NULL,
    title TEXT,
    album TEXT,
    artist TEXT,
    album_artist TEXT,
    composer TEXT,
    genre TEXT,
    store_genre_id INTEGER,
    kind TEXT,
    comments TEXT,
    grouping TEXT,
    work_name TEXT,
    movement_name TEXT,
    movement_number INTEGER NOT NULL,
    movement_total INTEGER NOT NULL,
    sort_title TEXT,
    sort_album TEXT,
    sort_artist TEXT,
    sort_album_artist TEXT,
    sort_composer TEXT,
    sort_show TEXT,
    sort_title_mode TEXT NOT NULL,
    sort_album_mode TEXT NOT NULL,
    sort_artist_mode TEXT NOT NULL,
    sort_album_artist_mode TEXT NOT NULL,
    sort_composer_mode TEXT NOT NULL,
    sort_show_mode TEXT NOT NULL,
    track_number INTEGER NOT NULL,
    track_total INTEGER NOT NULL,
    disc_number INTEGER NOT NULL,
    disc_total INTEGER NOT NULL,
    season_number INTEGER,
    episode_number REAL,
    year INTEGER NOT NULL,
    bpm INTEGER NOT NULL,
    duration_ms INTEGER,
    file_size INTEGER,
    bit_rate INTEGER,
    is_vbr INTEGER,
    sample_rate REAL,
    audio_channel_count INTEGER,
    file_type_fourcc TEXT,
    codec_fourcc TEXT,
    video_width INTEGER,
    video_height INTEGER,
    video_codec_fourcc TEXT,
    video_bit_rate_kbps INTEGER,
    video_avc_profile_idc INTEGER,
    video_avc_level_idc INTEGER,
    video_frame_rate_milli INTEGER,
    video_color_bit_depth INTEGER,
    volume_adjustment INTEGER NOT NULL,
    normalization INTEGER,
    gapless_encoder_delay INTEGER,
    gapless_encoder_padding INTEGER,
    gapless_playback_flags INTEGER,
    gapless_total_samples INTEGER,
    gapless_last_eight_frames_offset INTEGER,
    equalizer_raw TEXT,
    equalizer_preset_id INTEGER,
    equalizer_name TEXT,
    star_rating INTEGER NOT NULL,
    stars INTEGER NOT NULL,
    suggestion_flag_raw INTEGER NOT NULL,
    suggestion_flag TEXT NOT NULL,
    suggestion_locally_modified INTEGER NOT NULL,
    date_suggestion_flag_modified_utc TEXT,
    disabled INTEGER NOT NULL,
    skip_when_shuffling INTEGER NOT NULL,
    has_been_played INTEGER NOT NULL,
    remember_playback_position INTEGER NOT NULL,
    show_composer_in_all_views INTEGER NOT NULL,
    use_work_and_movement INTEGER NOT NULL,
    album_is_compilation INTEGER NOT NULL,
    part_of_gapless_album INTEGER NOT NULL,
    playlist_only INTEGER NOT NULL,
    purchased INTEGER NOT NULL,
    has_custom_lyrics INTEGER NOT NULL,
    has_pending_cloud_lyrics_upload INTEGER NOT NULL,
    has_pending_cloud_lyrics INTEGER NOT NULL,
    has_unsynced_local_changes INTEGER NOT NULL,
    custom_lyrics_hash INTEGER,
    has_catalog_synced_lyrics INTEGER,
    is_itunes_matched INTEGER,
    is_apple_music_catalog INTEGER,
    is_apple_digital_master INTEGER,
    is_cloud_unavailable INTEGER,
    is_available_in_catalog INTEGER,
    audio_traits_raw INTEGER NOT NULL,
    audio_traits TEXT NOT NULL,
    downloaded_audio_traits_raw INTEGER NOT NULL,
    downloaded_audio_traits TEXT NOT NULL,
    purchaser_account_id INTEGER,
    drm_account_id INTEGER,
    drm_platform INTEGER,
    drm_version_restrictions INTEGER,
    cloud_saga_id INTEGER,
    store_track_adam_id INTEGER,
    apple_music_store_album_id INTEGER,
    apple_music_store_artist_id INTEGER,
    apple_music_store_album_artist_id INTEGER,
    storefront_id INTEGER,
    purchaser_email TEXT,
    purchaser_name TEXT,
    downloaded_state_raw INTEGER NOT NULL,
    downloaded_state TEXT NOT NULL,
    cloud_status_raw INTEGER NOT NULL,
    cloud_status TEXT NOT NULL,
    cloud_album_id TEXT,
    cloud_artist_id TEXT,
    cloud_artwork_url TEXT,
    cloud_artwork_token TEXT,
    cloud_artwork_color_values TEXT,
    cloud_lyrics TEXT,
    cloud_lyrics_token TEXT,
    universal_playback_position_key TEXT,
    cloud_universal_library_id TEXT,
    redownload_params TEXT,
    content_advisory_raw INTEGER NOT NULL,
    content_advisory TEXT NOT NULL,
    media_type_raw INTEGER NOT NULL,
    media_type TEXT NOT NULL,
    playback_start_ms INTEGER NOT NULL,
    playback_stop_ms INTEGER NOT NULL,
    playback_bookmark_ms INTEGER,
    play_count INTEGER,
    true_play_count INTEGER,
    skip_count INTEGER,
    true_skip_count INTEGER,
    date_added_utc TEXT,
    date_modified_utc TEXT,
    date_last_played_utc TEXT,
    date_has_been_played_modified_utc TEXT,
    date_last_skipped_utc TEXT,
    date_released_utc TEXT,
    date_purchased_utc TEXT,
    date_cloud_synced_utc TEXT,
    file_url TEXT,
    legacy_file_path TEXT,
    book_path TEXT,
    album_persistent_id TEXT,
    artist_persistent_id TEXT,
    artwork_uuid TEXT,
    artwork_source_kind INTEGER,
    artwork_cache_state INTEGER,
    artwork_size_kind INTEGER,
    artwork_image_format_raw INTEGER,
    artwork_image_format TEXT,
    artwork_count INTEGER,
    embedded_artwork_raw INTEGER,
    embedded_artwork TEXT,
    artwork_total_size_bytes INTEGER,
    file_folder_count INTEGER,
    library_folder_count INTEGER,
    isrc TEXT,
    copyright TEXT
);

CREATE TABLE track_extra_strings (
    track_persistent_id TEXT NOT NULL,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (track_persistent_id, key)
);

CREATE TABLE playlists (
    persistent_id TEXT PRIMARY KEY NOT NULL,
    parent_persistent_id TEXT,
    name TEXT,
    description TEXT,
    kind TEXT NOT NULL,
    is_master INTEGER NOT NULL,
    is_folder INTEGER NOT NULL,
    is_smart INTEGER NOT NULL,
    is_subscribed INTEGER NOT NULL,
    show_in_profile_and_search INTEGER NOT NULL,
    system_kind_raw INTEGER NOT NULL,
    system_kind TEXT NOT NULL,
    suggestion_flag_raw INTEGER NOT NULL,
    suggestion_flag TEXT NOT NULL,
    suggestion_locally_modified INTEGER NOT NULL,
    date_suggestion_flag_modified_utc TEXT,
    date_created_utc TEXT,
    date_modified_utc TEXT,
    date_last_played_utc TEXT,
    date_cloud_published_utc TEXT,
    date_added_utc TEXT,
    play_count INTEGER NOT NULL,
    true_play_count INTEGER NOT NULL,
    refresh_interval_seconds INTEGER NOT NULL,
    share_mode_raw INTEGER NOT NULL,
    share_mode TEXT NOT NULL,
    cloud_saga_id INTEGER,
    universal_library_id TEXT,
    cloud_uuid TEXT,
    subscribed_container_url TEXT,
    owner_name TEXT,
    owner_id TEXT,
    author_social_profile_persistent_id TEXT,
    cloud_artwork_url TEXT,
    cloud_artwork_token TEXT,
    version_hash TEXT,
    motion_artwork_url TEXT,
    motion_preview_frame_url TEXT,
    motion_artwork_token TEXT,
    cover_artwork_recipe TEXT,
    group_sort_key TEXT,
    artwork_uuid TEXT,
    artwork_source_kind INTEGER,
    artwork_cache_state INTEGER,
    artwork_size_kind INTEGER,
    artwork_image_format_raw INTEGER,
    artwork_image_format TEXT,
    declared_track_count INTEGER NOT NULL,
    smart_live_updating INTEGER,
    smart_match_rules INTEGER,
    smart_match_only_checked_items INTEGER,
    smart_is_genius INTEGER,
    smart_limit_count INTEGER,
    smart_limit_unit_raw INTEGER,
    smart_limit_unit TEXT,
    smart_limit_selection TEXT,
    smart_conjunction TEXT,
    view_as TEXT,
    sort_field TEXT,
    sort_ascending INTEGER
);

CREATE TABLE playlist_items (
    playlist_persistent_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    track_persistent_id TEXT NOT NULL,
    PRIMARY KEY (playlist_persistent_id, position)
);

CREATE TABLE playlist_visible_columns (
    playlist_persistent_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    column_name TEXT NOT NULL,
    PRIMARY KEY (playlist_persistent_id, position)
);

CREATE TABLE smart_playlist_rule_groups (
    playlist_persistent_id TEXT NOT NULL,
    group_id INTEGER NOT NULL,
    parent_group_id INTEGER,
    position INTEGER NOT NULL,
    depth INTEGER NOT NULL,
    conjunction TEXT NOT NULL,
    negated INTEGER NOT NULL,
    PRIMARY KEY (playlist_persistent_id, group_id)
);

CREATE TABLE smart_playlist_rules (
    playlist_persistent_id TEXT NOT NULL,
    rule_index INTEGER NOT NULL,
    group_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    field_raw INTEGER NOT NULL,
    field TEXT NOT NULL,
    operator_raw INTEGER NOT NULL,
    operator TEXT NOT NULL,
    description TEXT NOT NULL,
    value_json TEXT NOT NULL,
    PRIMARY KEY (playlist_persistent_id, rule_index)
);

CREATE TABLE social_profiles (
    persistent_id TEXT PRIMARY KEY NOT NULL,
    profile_id TEXT,
    name TEXT,
    handle TEXT,
    avatar_id TEXT,
    avatar_url TEXT,
    artwork_uuid TEXT,
    artwork_source_kind INTEGER,
    artwork_cache_state INTEGER,
    artwork_size_kind INTEGER,
    artwork_image_format_raw INTEGER,
    artwork_image_format TEXT
);

CREATE TABLE pending_cloud_deletions (
    cloud_saga_id INTEGER NOT NULL,
    kind_raw INTEGER NOT NULL,
    kind TEXT NOT NULL
);

-- Indexes

CREATE INDEX idx_tracks_album_pid ON tracks(album_persistent_id);
CREATE INDEX idx_tracks_artist_pid ON tracks(artist_persistent_id);
CREATE INDEX idx_tracks_title ON tracks(title);
CREATE INDEX idx_tracks_artist ON tracks(artist);
CREATE INDEX idx_tracks_album ON tracks(album);
CREATE INDEX idx_tracks_cloud_status ON tracks(cloud_status);
CREATE INDEX idx_tracks_suggestion ON tracks(suggestion_flag);
CREATE INDEX idx_tracks_unsynced ON tracks(has_unsynced_local_changes);
CREATE INDEX idx_albums_artist ON albums(artist);
CREATE INDEX idx_albums_title ON albums(title);
CREATE INDEX idx_artists_name ON artists(name);
CREATE INDEX idx_playlists_parent ON playlists(parent_persistent_id);
CREATE INDEX idx_playlists_name ON playlists(name);
CREATE INDEX idx_playlists_kind ON playlists(kind);
CREATE INDEX idx_playlist_items_track ON playlist_items(track_persistent_id);
CREATE INDEX idx_smart_playlist_rules_group ON smart_playlist_rules(playlist_persistent_id, group_id);

-- Views

CREATE VIEW v_playlist_tracks AS
SELECT
    p.persistent_id AS playlist_persistent_id,
    p.name AS playlist_name,
    p.kind AS playlist_kind,
    p.system_kind AS playlist_system_kind,
    pi.position AS position,
    t.persistent_id AS track_persistent_id,
    t.title AS track_title,
    t.artist AS track_artist,
    t.album AS track_album,
    t.duration_ms AS duration_ms,
    t.playlist_only AS track_playlist_only,
    t.store_track_adam_id AS store_track_adam_id
FROM playlist_items pi
JOIN playlists p ON p.persistent_id = pi.playlist_persistent_id
LEFT JOIN tracks t ON t.persistent_id = pi.track_persistent_id
WHERE p.is_master = 0
  AND p.is_folder = 0
  AND p.system_kind_raw != 63 -- 63 = DistinguishedPlaylistKind::HiddenCloudPlaylistOnlyTracks
ORDER BY pi.playlist_persistent_id, pi.position;

CREATE VIEW v_tracks_enriched AS
SELECT
    t.*,
    al.title AS linked_album_title,
    al.catalog_genre AS album_catalog_genre,
    al.suggestion_flag AS album_suggestion_flag,
    ar.name AS linked_artist_name,
    ar.suggestion_flag AS artist_suggestion_flag
FROM tracks t
LEFT JOIN albums al ON al.persistent_id = t.album_persistent_id
LEFT JOIN artists ar ON ar.persistent_id = t.artist_persistent_id;
