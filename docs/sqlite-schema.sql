-- Canonical SQLite DDL exported by `musicdb::Library::export_sqlite`.
-- Checked read-only by `tests/sqlite_schema.rs`.
-- Review any diff intentionally: confirm it matches your anticipated change,
-- and bump `SQLITE_SCHEMA_VERSION` when introducing a breaking DDL change.

PRAGMA user_version = 2;

-- Tables

CREATE TABLE library_metadata (
    persistent_id TEXT PRIMARY KEY NOT NULL,
    itunes_persistent_id TEXT,
    revision_hash TEXT NOT NULL,
    file_size INTEGER NOT NULL,
    app_version TEXT NOT NULL,
    format_major_version INTEGER NOT NULL,
    format_minor_version INTEGER NOT NULL,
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
    songs_view_preferences_json TEXT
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
    has_local_custom_lyrics INTEGER NOT NULL,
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
    copyright TEXT,
    extra_strings_json TEXT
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
    smart_playlist_json TEXT,
    view_as TEXT,
    sort_field TEXT,
    sort_ascending INTEGER,
    view_preferences_json TEXT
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
    deletion_kind_raw INTEGER NOT NULL,
    deletion_kind TEXT NOT NULL
);

CREATE TABLE playlist_items (
    playlist_persistent_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    track_persistent_id TEXT NOT NULL,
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
  AND p.system_kind_raw != 63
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

-- View columns: v_playlist_tracks (12 columns)
--   0: playlist_persistent_id
--   1: playlist_name
--   2: playlist_kind
--   3: playlist_system_kind
--   4: position
--   5: track_persistent_id
--   6: track_title
--   7: track_artist
--   8: track_album
--   9: duration_ms
--   10: track_playlist_only
--   11: store_track_adam_id

-- View columns: v_tracks_enriched (160 columns)
--   0: persistent_id
--   1: title
--   2: album
--   3: artist
--   4: album_artist
--   5: composer
--   6: genre
--   7: store_genre_id
--   8: kind
--   9: comments
--   10: grouping
--   11: work_name
--   12: movement_name
--   13: movement_number
--   14: movement_total
--   15: sort_title
--   16: sort_album
--   17: sort_artist
--   18: sort_album_artist
--   19: sort_composer
--   20: sort_show
--   21: sort_title_mode
--   22: sort_album_mode
--   23: sort_artist_mode
--   24: sort_album_artist_mode
--   25: sort_composer_mode
--   26: sort_show_mode
--   27: track_number
--   28: track_total
--   29: disc_number
--   30: disc_total
--   31: year
--   32: bpm
--   33: duration_ms
--   34: file_size
--   35: bit_rate
--   36: is_vbr
--   37: sample_rate
--   38: audio_channel_count
--   39: file_type_fourcc
--   40: codec_fourcc
--   41: video_width
--   42: video_height
--   43: video_codec_fourcc
--   44: video_bit_rate_kbps
--   45: video_avc_profile_idc
--   46: video_avc_level_idc
--   47: video_frame_rate_milli
--   48: video_color_bit_depth
--   49: volume_adjustment
--   50: normalization
--   51: gapless_encoder_delay
--   52: gapless_encoder_padding
--   53: gapless_playback_flags
--   54: gapless_total_samples
--   55: gapless_last_eight_frames_offset
--   56: equalizer_raw
--   57: equalizer_preset_id
--   58: equalizer_name
--   59: star_rating
--   60: stars
--   61: suggestion_flag_raw
--   62: suggestion_flag
--   63: suggestion_locally_modified
--   64: date_suggestion_flag_modified_utc
--   65: disabled
--   66: skip_when_shuffling
--   67: has_been_played
--   68: remember_playback_position
--   69: show_composer_in_all_views
--   70: use_work_and_movement
--   71: album_is_compilation
--   72: part_of_gapless_album
--   73: playlist_only
--   74: purchased
--   75: has_custom_lyrics
--   76: has_local_custom_lyrics
--   77: has_pending_cloud_lyrics
--   78: has_unsynced_local_changes
--   79: custom_lyrics_hash
--   80: has_catalog_synced_lyrics
--   81: is_itunes_matched
--   82: is_apple_music_catalog
--   83: is_apple_digital_master
--   84: is_cloud_unavailable
--   85: is_available_in_catalog
--   86: audio_traits_raw
--   87: audio_traits
--   88: downloaded_audio_traits_raw
--   89: downloaded_audio_traits
--   90: purchaser_account_id
--   91: drm_account_id
--   92: drm_platform
--   93: drm_version_restrictions
--   94: cloud_saga_id
--   95: store_track_adam_id
--   96: apple_music_store_album_id
--   97: apple_music_store_artist_id
--   98: apple_music_store_album_artist_id
--   99: storefront_id
--   100: purchaser_email
--   101: purchaser_name
--   102: downloaded_state_raw
--   103: downloaded_state
--   104: cloud_status_raw
--   105: cloud_status
--   106: cloud_album_id
--   107: cloud_artist_id
--   108: cloud_artwork_url
--   109: cloud_artwork_token
--   110: cloud_artwork_color_values
--   111: cloud_lyrics
--   112: cloud_lyrics_token
--   113: universal_playback_position_key
--   114: cloud_universal_library_id
--   115: redownload_params
--   116: content_advisory_raw
--   117: content_advisory
--   118: media_type_raw
--   119: media_type
--   120: playback_start_ms
--   121: playback_stop_ms
--   122: playback_bookmark_ms
--   123: play_count
--   124: true_play_count
--   125: skip_count
--   126: true_skip_count
--   127: date_added_utc
--   128: date_modified_utc
--   129: date_last_played_utc
--   130: date_has_been_played_modified_utc
--   131: date_last_skipped_utc
--   132: date_released_utc
--   133: date_purchased_utc
--   134: date_cloud_synced_utc
--   135: file_url
--   136: legacy_file_path
--   137: book_path
--   138: album_persistent_id
--   139: artist_persistent_id
--   140: artwork_uuid
--   141: artwork_source_kind
--   142: artwork_cache_state
--   143: artwork_size_kind
--   144: artwork_image_format_raw
--   145: artwork_image_format
--   146: artwork_count
--   147: embedded_artwork_raw
--   148: embedded_artwork
--   149: artwork_total_size_bytes
--   150: file_folder_count
--   151: library_folder_count
--   152: isrc
--   153: copyright
--   154: extra_strings_json
--   155: linked_album_title
--   156: album_catalog_genre
--   157: album_suggestion_flag
--   158: linked_artist_name
--   159: artist_suggestion_flag
