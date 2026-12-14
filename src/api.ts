import { invoke, isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrent as getCurrentDeepLink, onOpenUrl } from "@tauri-apps/plugin-deep-link";

export type SyncTargetConfig =
  | { kind: "webdav"; endpointUrl: string; auth: "none" | "basic" | "bearer"; username: string }
  | { kind: "s3"; endpointUrl: string; region: string; bucket: string; prefix: string; accessKeyId: string; forcePathStyle: boolean };
export interface WebdavProbeRequest { operationId: string; targetId: string; expectedRevision: number; confirm: boolean }
export type S3ProbeRequest = WebdavProbeRequest;
export interface S3ProbeOutcome { targetId: string; targetRevision: number; status: "index_available" | "index_absent" | "failed" | "cancelled" | "interrupted"; checkedAt: number; durationMs: number | null; responseStatus: number | null; errorCode: string | null; indexRevision: number | null; indexSha256: string | null }
export interface RemoteSnapshotReview {
  operationId: string; targetId: string; targetRevision: number; headSha256: string; createdAt: number; expiresAt: number;
  head: { etag: string; index: { format: string; revision: number; publication_id: string; snapshot_id: string; manifest_sha256: string; archive_sha256: string; archive_size: number; published_at: number; previous_index_sha256: string | null } } | null;
}
export type WebdavSnapshotReview = RemoteSnapshotReview;
export interface WebdavSnapshotDownloadRequest { source: WebdavProbeRequest; reviewOperationId: string; expectedHeadSha256: string }
export type S3SnapshotReview = WebdavSnapshotReview;
export type S3SnapshotDownloadRequest = WebdavSnapshotDownloadRequest;
export interface WebdavUploadRequest { remote: WebdavSnapshotDownloadRequest; exportReviewOperationId: string; expectedContentSha256: string; confirmNoEmbeddedCredentials: boolean; confirmReplaceRemote: boolean }
export interface WebdavUploadView {
  protocol: "webdav" | "s3"; operationId: string; targetId: string; targetRevision: number; status: OperationStatusResponse;
  publication: { plan: { operationId: string; targetId: string; targetRevision: number; base: WebdavSnapshotReview["head"]; next: NonNullable<WebdavSnapshotReview["head"]>["index"] }; stage: "prepared" | "uploading_archive" | "archive_uploaded" | "publishing_index" | "index_published" | "completed" | "cancelled" | "conflict" | "failed"; archiveWriteStarted: boolean; indexWriteStarted: boolean; errorCode: string | null; localArchiveState: "pending" | "ready" | "removed" } | null;
}
export type S3UploadRequest = WebdavUploadRequest;
export type S3UploadView = WebdavUploadView;
export type RemoteUploadView = WebdavUploadView;
export interface SyncArchiveEntry { publicationOperationId: string; syncOperationId: string | null; targetId: string; revision: number; createdAt: number; archiveSha256: string; archiveSize: number; archiveEtag: string | null; publicationStage: NonNullable<WebdavUploadView["publication"]>["stage"] | null; localArchiveState: "pending" | "ready" | "removed"; canCleanup: boolean; canRemoteCleanup: boolean }
export interface SyncArchivePage { itemList: SyncArchiveEntry[]; nextCursor: string | null }
export interface ArchiveCleanupRequest { operationId: string; publicationOperationId: string; syncOperationId?: string; expectedRevision: number; archiveSha256: string; archiveSize: number; confirm: boolean }
export interface ArchiveCleanupView { request: ArchiveCleanupRequest; status: OperationStatusResponse; outcome: "removed" | "already_absent" | null }
export interface RemoteArchiveCleanupRequest { operationId: string; publicationOperationId: string; expectedRevision: number; archiveSha256: string; archiveSize: number; expectedArchiveEtag: string; confirm: boolean }
export interface RemoteArchiveCleanupView { request: RemoteArchiveCleanupRequest; status: OperationStatusResponse; outcome: "removed" | "already_absent" | null }
export interface IncomingEntry { importOperationId: string; stageId: string; stageSha256: string; createdAt: number; fileCount: number; plannedBytes: number; cleanupStatus: "none" | "pending" | "completed" | "failed"; canCleanup: boolean }
export interface IncomingPage { itemList: IncomingEntry[]; nextCursor: string | null }
export interface IncomingCleanupRequest { operationId: string; importOperationId: string; stageId: string; expectedStageSha256: string; confirm: boolean }
export interface IncomingCleanupView { request: IncomingCleanupRequest; status: OperationStatusResponse; confirmedRemovedCount: number; confirmedRemovedBytes: number; alreadyAbsentCount: number }
export interface PortableExportReview { operationId: string; contentSha256: string; objectCount: number; resourceCount: number; resourceBytes: number; createdAt: number; expiresAt: number }
export interface PortableExportRequest { operationId: string; reviewOperationId: string; expectedContentSha256: string; confirm: boolean; confirmNoEmbeddedCredentials: boolean }
export interface WebdavProbeOutcome { targetId: string; targetRevision: number; status: "available" | "failed" | "cancelled" | "interrupted"; checkedAt: number; durationMs: number | null; responseStatus: number | null; errorCode: string | null }
export interface SyncTargetView { targetId: string; name: string; config: SyncTargetConfig; revision: number; configuredSlotList: string[]; pending: boolean; lastProbe?: WebdavProbeOutcome | null; lastS3Probe?: S3ProbeOutcome | null }
export interface SyncTargetWriteRequest { operationId: string; targetId: string; expectedRevision: number; name: string; config: SyncTargetConfig; confirm: boolean }
export interface SyncTargetDeleteRequest { operationId: string; targetId: string; expectedRevision: number; confirm: boolean }
export interface SyncCredentialUpdateRequest { operationId: string; targetId: string; expectedRevision: number; changeList: CredentialEdit[]; confirm: boolean }
export interface SyncCredentialUpdateView { operationId: string; targetId: string; revision: number; cleanupRequired: boolean }
export interface SyncCredentialStatusView { targetId: string; revision: number; pending: boolean; slotList: Array<{ slot: string; kind: CredentialKind; readable: boolean }> }

export type ProviderCategory = "official" | "custom" | "local" | "preset";
export type Protocol = "anthropic_messages" | "openai_chat" | "openai_responses" | "gemini_native";
export type AuthType = "api_key" | "oauth" | "custom_header" | "none";
export type ToolId = "claude_code" | "claude_desktop" | "codex" | "gemini_cli" | "grok_build" | "open_code" | "open_claw" | "hermes" | "pi" | "minimax_code";
export interface CommandError {
  code: string;
  message: string;
  retryable: boolean;
  operationId?: string;
  details: {
    currentRevision?: number;
    expectedRevision?: number;
    current_revision?: number;
    expected_revision?: number;
    retry_after_seconds?: number;
    path_id?: string;
    field_errors?: Record<string, string>;
    operation_status?: { publication_state?: string; status?: string; phase?: string; recovery_state?: string; cleanup_status?: string; error_code?: string; progress_current?: number; progress_total?: number; before_hash?: string; actual_hash?: string; after_hash?: string; cancellable?: boolean; cancel_requested?: boolean };
  };
}
export interface Provider { providerId: string; name: string; nameZh?: string | null; category: ProviderCategory; protocol: Protocol; baseUrl: string; authType: AuthType; routeEligibility: "allowed" | "denied" | "unknown"; verificationState: "verified" | "unverified" | "expired" | "invalid"; models: string[]; enabled: boolean; sortOrder: number; revision: number }
export interface ProviderExportItem { name: string; nameZh?: string | null; category: ProviderCategory; protocol: Protocol; baseUrl: string; authType: AuthType; models: string[]; enabled: boolean }
export interface ProviderExport { format: string; version: number; providers: ProviderExportItem[] }
export interface ProviderImportResult { operationId: string; importedList: Provider[]; skippedCount: number }
export interface DeepLinkPreview { operationId: string; action: "import" | "open"; kind?: "provider" | "mcp" | "prompt" | null; nonce?: string | null; expiresAt?: number | null; payloadHash?: string | null; affectedCount: number; resource?: string | null; resourceId?: string | null }
export interface ProviderPatch { name: string; nameZh?: string | null; category: ProviderCategory; protocol: Protocol; baseUrl: string; authType: AuthType; models: string[]; enabled: boolean }
export interface ProviderWriteRequest { operationId: string; providerId?: string; expectedRevision: number; patch: ProviderPatch; credentialChanges: Array<{ slot: string; intent: "set" | "clear" | "keep"; credentialOperationId?: string }>; confirm: boolean }
export interface ProviderDeleteRequest { operationId: string; providerId: string; expectedRevision: number; confirm: boolean }
export interface ProviderPreset { presetId: string; seedVersion: number; name: string; nameZh: string; category: ProviderCategory; protocol: Protocol; baseUrl: string; authType: AuthType; models: string[]; note: string }
export interface ProviderPresetApplyRequest { operationId: string; presetId: string; confirm: boolean }
export type ProviderPresetField = "name" | "nameZh" | "category" | "protocol" | "baseUrl" | "authType" | "models";
export interface ProviderPresetUpdatePreview { providerId: string; providerRevision: number; presetId: string; currentSeedVersion: number; availableSeedVersion: number; canUpdate: boolean; previewHash: string; fieldList: Array<{ field: ProviderPresetField; currentValue: string | string[] | null; proposedValue: string | string[] | null; isUserOwned: boolean }> }
export interface ProviderPresetUpdateRequest { operationId: string; providerId: string; expectedRevision: number; previewHash: string; confirm: boolean }
export interface ConnectionTestRequest { providerId: string; expectedRevision: number; timeoutSeconds: number; credentialSlot?: string | null; credentialOperationId?: string | null }
export interface ConnectionTestResult { providerId: string; revision: number; status: "reachable" | "failed"; statusCode?: number | null; latencyMs?: number | null; errorCode?: string | null }
export type CredentialKind = "api_key" | "oauth_access_token" | "oauth_refresh_token" | "custom_header";
export interface CredentialInputRequest { providerId: string; expectedRevision: number; kind: CredentialKind; slot: string }
export type CredentialEdit = { intent: "set"; kind: CredentialKind; slot: string; inputHandle: string } | { intent: "clear"; kind: CredentialKind; slot: string };
export interface CredentialUpdateRequest { operationId: string; providerId: string; expectedRevision: number; changeList: CredentialEdit[]; confirm: boolean }
export interface CredentialUpdateView { operationId: string; providerId: string; revision: number; cleanupRequired: boolean }
export interface CredentialProviderStatus { providerId: string; revision: number; pending: boolean; slotList: Array<{ kind: CredentialKind; slot: string; readable: boolean }> }
export interface Page<T> { items: T[]; nextCursor?: string | null; hasMore: boolean }
export interface ToolDetection { toolId: ToolId; pathId?: string | null; version?: string | null; versionSource?: string | null; contractVersion: number; capabilityState: string; configHash?: string | null; detected: boolean; readOnlyReason?: string | null; restartRequired?: boolean | null }
export interface WslDistributionView { distributionId: string }
export interface WslDiscoveryView { platform: "windows" | "unsupported" | string; status: "discovered" | "no_distribution" | "unavailable" | "unsupported_platform" | string; distributionList: WslDistributionView[]; configPathStatus: "unverified" | string; readOnlyReason: string }
export interface WslPathPreviewView { status: "resolved" | "distribution_not_found" | "unavailable" | "unsupported_platform" | string; distributionId: string; linuxPath: string; windowsPath?: string | null; readOnlyReason: string }
export interface ToolManagedValue { keyPath: string[]; value?: string | null; present: boolean; redacted: boolean }
export interface ToolConfigReadView { toolId: ToolId; pathId: string; configHash: string; cliRevision?: number | null; format: string; managedValueList: ToolManagedValue[]; readOnly: boolean; readOnlyReason?: string | null }
export interface ToolConfigFieldPatch { keyPath: string[]; value?: string | null }
export interface ToolConfigPublishRequest { operationId: string; toolId: ToolId; mode: ToolMode; expectedConfigHash: string; expectedCliRevision?: number | null; patchList: ToolConfigFieldPatch[]; confirm: boolean }
export interface DirectCompanionHash { pathId: string; sha256: string }
export interface DirectProviderSelection { toolId: ToolId; providerId: string; modelId: string; expectedProviderRevision: number; expectedBindingRevision: number | null; expectedConfigHash: string; expectedCliRevision?: number | null; companionHashList?: DirectCompanionHash[] }
export interface DirectProviderSwitchRequest { operationId: string; selection: DirectProviderSelection; confirm: boolean }
export interface DirectProviderPreview { selection: DirectProviderSelection; contractVersion: number; observedVersion: string; diffList: ToolConfigFieldDiff[]; companionDiffList: Array<{ pathId: string; diffList: ToolConfigFieldDiff[] }>; restartRequired: boolean | null }
export interface ToolConfigFieldDiff { keyPath: string[]; before?: string | null; after?: string | null; changed: boolean; redacted: boolean }
export type RoutingNativePreviewRequest = { kind: "takeover"; providerId: string; modelId: string } | { kind: "restore" };
export interface RoutingTakeoverRequest { operationId: string; toolId: "codex"; providerId: string; modelId: string; expectedBindingRevision: number; expectedTokenRevision: number; expectedConfigHash: string; listenPort: number; confirm: boolean }
export interface RoutingRestoreRequest { operationId: string; takeoverOperationId: string; expectedBindingRevision: number; expectedConfigHash: string; confirm: boolean }
export type RoutingNativeSelection = { kind: "takeover"; request: RoutingTakeoverRequest; sourceSha256: string } | { kind: "restore"; request: RoutingRestoreRequest };
export interface RoutingNativePreview { selection: RoutingNativeSelection; cliRevision?: number | null; contractVersion: number; observedVersion: string; diffList: ToolConfigFieldDiff[] }
export interface ToolConfigPreviewView { toolId: ToolId; pathId: string; configHash: string; cliRevision?: number | null; format: string; diffList: ToolConfigFieldDiff[]; readOnly: boolean; readOnlyReason?: string | null }
export type ToolMode = "direct" | "routing" | "aggregation";
export type ConfigIntent = { kind: "set_mode"; mode: ToolMode } | { kind: "set_provider"; providerId: string };
export interface ConfigWriteRequest { operationId: string; toolId: ToolId; expectedRevision: number; expectedFileHashes: Array<{ pathId: string; sha256?: string | null }>; intent: ConfigIntent; confirm: boolean }
export interface ToolBinding { toolId: ToolId; mode: "direct" | "routing" | "aggregation"; currentProviderId?: string | null; directProviderId?: string | null; routeProviderId?: string | null; revision: number; runtimeStatus: string; restartRequired?: boolean | null; configHash?: string | null; nativeProjectionPending: boolean }
export interface PathsView { configDir: string; databasePath: string; backupDir: string; logDir: string; skillsDir: string; sessionsDir: string }
export interface SettingsView { theme: "system" | "light" | "dark"; language: "zh-CN" | "en"; listenPort: number; backupPolicy: "on_change" | "daily" | "manual"; allowLocalProvider: boolean; revision: number }
export type SettingsPatch = Omit<SettingsView, "revision">;
export interface SettingsWriteRequest { operationId: string; expectedRevision: number; patch: SettingsPatch; confirm: boolean }
export interface RuntimeStatusView { listening: boolean; address: string; port: number; activeTools: string[]; status: string; logWriteFailures: number; logQueuePending: number; logCollectionIncomplete: boolean; restoreIntentPending: boolean; restoreError?: string | null }
export type HermesMemoryKind = "memory" | "user";
export interface HermesMemoryFile { kind: HermesMemoryKind; pathId: string; exists: boolean; content?: string | null; contentHash?: string | null; readOnly: boolean; readOnlyReason?: string | null }
export interface HermesMemoryView { fileList: HermesMemoryFile[]; writeSupported: boolean; writeBlockReason: string }
export interface HermesMemoryWriteResult { operationId: string; kind: "memory" | "user"; pathId: string; status: "published" | "unchanged" | string; existedBefore: boolean; contentHash: string }
export interface QuotaView { providerId: string; accountId?: string | null; quotaKind: string; remaining?: string | null; resetAt?: number | null; collectedAt?: number | null; source?: string | null; status: "unknown" | "available" | "unavailable" | "authentication_required"; providerRevision: number | null; canRefresh: boolean; isStale: boolean; isBalanceSufficient: boolean | null; allowanceList?: QuotaAllowance[]; balanceList: Array<{ currency: string; totalBalance: string; grantedBalance: string; toppedUpBalance: string }>; errorCode: string | null }
export interface QuotaRefreshRequest { operationId: string; providerId: string; expectedRevision: number; confirm: boolean }
export interface QuotaAllowance { scope: "key_limit" | "workspace_default_member" | "workspace_default_key" | "member" | "api_key" | "workspace"; currency: "USD"; limit: string | null; remaining: string | null; spent: string | null; resetInterval: "daily" | "weekly" | "monthly" | null; resetAt: number | null; includesByok: boolean | null; isEffective: boolean }
export interface QuotaRefreshView { request: QuotaRefreshRequest; status: OperationStatusResponse; quota: QuotaView | null }
export type AccountCredentialSlot = { kind: CredentialKind; slot: string }
export interface AccountAuthenticateRequest { operationId: string; providerId: string; credentialSlot: AccountCredentialSlot; timeoutSeconds: number; confirm: boolean }
export interface AccountRefreshRequest { operationId: string; providerId: string; credentialSlot: AccountCredentialSlot; timeoutSeconds: number; confirm: boolean }
export interface AccountOperationResult { operationId: string; status: string }
export interface McpCredentialSlot { slot: string; kind: "api_key" | "oauth_access_token" | "oauth_refresh_token" | "custom_header" }
export interface McpCredentialInputRequest { mcpId: string; expectedRevision: number; kind: CredentialKind; slot: string }
export type McpCredentialEdit = { intent: "set"; kind: CredentialKind; slot: string; inputHandle: string } | { intent: "clear"; kind: CredentialKind; slot: string };
export interface McpCredentialUpdateRequest { operationId: string; mcpId: string; expectedRevision: number; changeList: McpCredentialEdit[]; confirm: boolean }
export interface McpCredentialUpdateView { operationId: string; mcpId: string; revision: number; cleanupRequired: boolean }
export interface McpCredentialStatus { mcpId: string; revision: number; pending: boolean; slotList: Array<{ kind: CredentialKind; slot: string; readable: boolean }> }
export interface McpNativeOptions {
  transport: "stdio" | "http" | "sse";
  environmentList: Array<{ name: string; value: { source: "empty" } | { source: "credential"; slot: string } }>;
  headerList: McpNativeOptions["environmentList"];
  argumentCredentialList: Array<{ index: number; slot: string; prefix: string }>;
}
export interface McpConfig { command?: string | null; argumentList: string[]; url?: string | null; credentialSlotList: McpCredentialSlot[]; nativeOptions?: McpNativeOptions }
export interface NativeMcpPreview { previewId: string; candidateList: Array<{ candidateId: string; name: string; config: McpConfig }> }
export interface NativeMcpDiscoveryPreview { toolId: ToolId; pathId: string; observedVersion: string; configHash: string; preview: NativeMcpPreview }
export interface NativeMcpImportRequest { operationId: string; previewId: string; candidateIdList: string[]; confirm: boolean }
export interface NativeMcpImportResult { operationId: string; importedIdList: string[] }
export interface McpToolSyncSelection { mcpId: string; toolId: ToolId; expectedMcpRevision: number; expectedBindingRevision: number }
export interface McpToolSyncPreview { selection: McpToolSyncSelection; pathId: string; nodeName: string; configHash: string; cliRevision: number | null; observedVersion: string; action: "add" | "update" | "remove" | "unchanged"; credentialCount: number }
export interface McpToolSyncRequest { operationId: string; selection: McpToolSyncSelection; expectedConfigHash: string; expectedCliRevision: number | null; confirm: boolean }
export interface McpToolBatchItem { mcpId: string; expectedMcpRevision: number; expectedBindingRevision: number; enabled: boolean }
export interface McpToolBatchSelection { toolId: ToolId; itemList: McpToolBatchItem[] }
export interface McpToolBatchPreview { selection: McpToolBatchSelection; itemList: McpToolSyncPreview[]; configHash: string; cliRevision: number | null; observedVersion: string }
export interface McpToolBatchRequest { operationId: string; selection: McpToolBatchSelection; expectedConfigHash: string; expectedCliRevision: number | null; confirm: boolean }
export interface McpBinding { toolId: ToolId; enabled: boolean; revision: number }
export interface Mcp { mcpId: string; name: string; description?: string | null; config: McpConfig; bindingList: McpBinding[]; revision: number; createdAt: number; updatedAt: number }
export interface McpExportBinding { toolId: ToolId; enabled: boolean }
export interface McpExportItem { name: string; description?: string | null; config: McpConfig; bindingList: McpExportBinding[] }
export interface McpExport { format: string; version: number; mcpList: McpExportItem[] }
export interface McpImportResult { operationId: string; importedList: Mcp[]; skippedCount: number }
export interface McpListRequest { query?: string | null; cursor?: string | null; limit: number }
export interface McpBindingPatch { toolId: ToolId; enabled: boolean; expectedRevision: number }
export interface McpWriteRequest { operationId: string; mcpId?: string; expectedRevision: number; name: string; description?: string | null; config: McpConfig; bindingPatchList: McpBindingPatch[]; confirm: boolean }
export interface Prompt { promptId: string; name: string; promptType: string; content: string; enabled: boolean; bindingList: Array<{ toolId: ToolId; targetPath: string; enabled: boolean; sortOrder: number; revision: number }>; revision: number; contentHash: string; updatedAt: number }
export interface PromptWriteRequest { operationId: string; promptId?: string; expectedRevision: number; name: string; promptType: string; content: string; enabled: boolean; bindingPatchList: Array<{ toolId: ToolId; targetPath: string; enabled: boolean; sortOrder: number; expectedRevision: number }>; confirm: boolean }
export interface PromptExportItem { name: string; promptType: string; content: string; enabled: boolean; bindingList: Array<{ toolId: ToolId; targetPath: string; enabled: boolean; sortOrder: number; expectedRevision: number }> }
export interface PromptExport { format: string; version: number; promptList: PromptExportItem[] }
export interface PromptImportResult { operationId: string; importedList: Prompt[]; skippedCount: number }
export type PromptSyncSelection = { toolId: "claude_code"; targetPath: "CLAUDE.md" } | { toolId: "codex"; targetPath: "AGENTS.md" } | { toolId: "gemini_cli"; targetPath: "GEMINI.md" };
export interface PromptSyncPreview { selection: PromptSyncSelection; sourceHash: string; configHash: string; cliRevision: number | null; observedVersion: string; changeList: Array<{ promptId: string; name: string | null; action: "add" | "update" | "remove" | "unchanged" }>; hasChange: boolean; orderChanged: boolean }
export interface PromptSyncRequest { operationId: string; selection: PromptSyncSelection; expectedSourceHash: string; expectedConfigHash: string; expectedCliRevision: number | null; confirm: boolean }
export interface PromptNativePreview { selection: PromptSyncSelection; sourceHash: string; configHash: string; cliRevision: number | null; observedVersion: string; content: string; existingPromptCount: number }
export interface PromptSourcePreview { selection: PromptSyncSelection; sourceHash: string; configHash: string; cliRevision: number | null; observedVersion: string; itemList: Array<{ promptId: string; name: string; localContent: string; sourceContent: string; contentChanged: boolean; orderChanged: boolean }> }
export interface PromptSourceResult { operationId: string; status: string; importedCount: number }
export interface ProjectResourceSnapshot { resourceId: string; resourceKind: "mcp" | "prompt" | "skill"; revision: number; bindingRevision: number; enabled: boolean; targetPath?: string | null; sortOrder: number }
export interface ProjectProviderConfiguration { enabled: boolean; sortOrder: number; modelMapping: Record<string, string> }
export interface ProjectProviderBindingSnapshot { revision: number | null; configuration: ProjectProviderConfiguration | null }
export interface ProjectToolSnapshot { toolId: ToolId; mode: "direct" | "routing" | "aggregation"; providerId?: string | null; providerRevision?: number | null; providerBinding?: ProjectProviderBindingSnapshot | null; resourceSnapshotList?: ProjectResourceSnapshot[]; resourceIdList: string[]; sourceRevision: number }
export interface Project { projectId: string; name: string; directoryId: string; snapshotId: string; snapshot: { toolList: ProjectToolSnapshot[] }; revision: number; createdAt: number; updatedAt: number }
export interface ProjectExportItem { name: string; directoryId: string; snapshot: { toolList: ProjectToolSnapshot[] } }
export interface ProjectExport { format: string; version: number; projectList: ProjectExportItem[] }
export interface ProjectImportResult { operationId: string; importedList: Project[]; skippedCount: number }
export interface ProjectQuery { projectId?: string | null; query?: string | null; cursor?: string | null; limit: number }
export interface ProjectSaveRequest { operationId: string; projectId?: string; expectedRevision: number; name: string; directoryId: string; snapshot: { toolList: ProjectToolSnapshot[] }; confirm: boolean }
export type ProjectConflictPolicy = "preview_only" | "keep_local" | "replace_local" | "ask_each";
export interface ProjectApplyRequest { operationId: string; projectId: string; snapshotId: string; expectedProjectRevision?: number; expectedCurrentStateHash?: string; resolutionList?: ProjectConflictResolution[]; conflictPolicy: ProjectConflictPolicy; confirm: boolean }
export type ProjectConflictTarget = { kind: "tool_binding"; toolId: ToolId } | { kind: "resource"; toolId: ToolId; resourceId: string; resourceKind: string; targetPath: string | null };
export interface ProjectConflictResolution { target: ProjectConflictTarget; choice: "keep_local" | "use_current" }
export interface ProjectConflictOption { target: ProjectConflictTarget; sourceRevision: number; sourceBindingExists?: boolean; currentRevision: number | null; state: "missing" | "revision_mismatch" | "ambiguous" | "version_unknown"; canUseCurrent: boolean }
export interface ProjectToolConfiguration { mode: "direct" | "routing" | "aggregation"; providerId: string | null }
export interface ProjectResourceConfiguration { enabled: boolean; sortOrder: number | null }
export interface ProjectConfigurationDiff { currentStateHash: string; toolList: Array<{ toolId: ToolId; current: ProjectToolConfiguration | null; desired: ProjectToolConfiguration; providerBindingChange?: { providerId: string; current: ProjectProviderConfiguration | null; desired: ProjectProviderConfiguration | null } | null; resourceChangeList: Array<{ resourceId: string; resourceKind: ProjectResourceSnapshot["resourceKind"]; targetPath: string | null; current: ProjectResourceConfiguration | null; desired: ProjectResourceConfiguration; isInSnapshot: boolean }> }> }
export interface ProjectApplyResult { operationId: string; projectId: string; snapshotId: string; status: "preview" | "committed" | "committed_pending_native_projection"; nativeProjectionPending: boolean; nativeProjectionBlockReason?: string | null; configurationDiff?: ProjectConfigurationDiff | null; resolutionOptionList?: ProjectConflictOption[]; resolutionList?: ProjectConflictResolution[]; resolutionsReviewed?: boolean; conflictList: Array<{ resourceId: string; resourceKind: string; toolId?: ToolId | null; targetPath?: string | null; sourceRevision: number; currentRevision?: number | null; state: "missing" | "revision_mismatch" | "ambiguous" | "version_unknown" }>; toolConflictList: Array<{ toolId: ToolId; sourceRevision: number; currentRevision?: number | null; state: "missing" | "revision_mismatch" | "ambiguous" | "version_unknown" }>; validatedToolList: ToolId[] }
export interface ProjectApplyRollbackResult { operationId: string; status: "rolled_back"; restoredToolCount: number; restoredResourceCount: number; conflictList: Array<{ targetId: string; resourceKind: string; targetPath?: string | null; expectedRevision: number | null; currentRevision?: number | null }> }
export interface ProjectPendingApplyView { projectId: string; projectName: string; result: ProjectApplyResult; operation: OperationStatusResponse }
export interface ProjectNativeFilePreview { toolId: ToolId; pathId: string; beforeHash: string; afterExists: boolean; afterHash: string; contractVersion: number; observedVersion: string; cliRevision: number | null; hasChange: boolean }
export interface ProjectNativePreview { intentHash: string; review: ProjectApplyResult; fileList: ProjectNativeFilePreview[] }
export interface ProjectNativeApplyRequest { application: ProjectApplyRequest; expectedIntentHash: string }
export interface ProjectNativePendingView { projectId: string; projectName: string; operation: OperationStatusResponse; canResume: boolean }
export interface ProjectNativePreparationCancelResult { preparationId: string; operationId: string; projectId: string; source: "preparation" | "operation" }
export interface SnapshotExportArtifact { format: "ADSN/1"; version: number; archiveBase64: string; archiveSha256: string; fileSize: number }
export type PortableObjectKind = "provider" | "tool_binding" | "tool_provider_binding" | "mcp" | "prompt" | "skill_repo" | "skill" | "project" | "pricing" | "routing";
export type PortableObjectState = "added" | "identical" | "conflict" | "identity_collision";
export type ReassociationReason = "missing_local" | "connection_changed" | "missing_slot" | "pending" | "reference_unverified" | "project_directory" | "native_tool_configuration";
export interface PortablePreviewItem { kind: PortableObjectKind; identity: string; label: string; state: PortableObjectState; incomingHash: string; existingHash: string | null; incomingRevision: string; existingRevision: string | null; collisionList: Array<{ kind: PortableObjectKind; identity: string; existingHash: string }>; reassociationList: Array<{ reason: ReassociationReason; slot: string | null; toolId: ToolId | null }> }
export interface PortablePreviewPage { operationId: string; snapshotId: string; archiveSha256: string; manifestSha256: string; localSnapshotSha256: string; previewSha256: string; createdAt: number; expiresAt: number; counts: { total: number; added: number; identical: number; conflict: number; identityCollision: number; reassociation: number }; items: PortablePreviewItem[]; nextCursor: string | null; hasMore: boolean }
export interface PortablePreviewQuery { operationId: string; cursor: string | null; limit: number; kind: PortableObjectKind | null; state: PortableObjectState | null }
export interface PortableImportSelection { kind: PortableObjectKind; identity: string; incomingHash: string; existingHash: string | null; choice: "keep_local" | "use_incoming" }
export interface PortableImportPlanRequest { previewOperationId: string; archiveSha256: string; expectedPreviewSha256: string; expectedLocalSnapshotSha256: string; selectionList: PortableImportSelection[] }
export interface PortableImportReview { reviewSha256: string; objectCount: number; credentialOwnerSet: Array<[PortableObjectKind, string]>; projectDirectoryMap: Record<string, string>; unlinkedItemList: PortablePreviewItem[] }
export interface RemoteImportSource { protocol: "webdav" | "s3"; download: WebdavSnapshotDownloadRequest; snapshotId: string; manifestSha256: string }
export interface SyncMergeReviewRequest { plan: PortableImportPlanRequest; remoteSource: RemoteImportSource }
export interface SyncMergeReview { importReview: PortableImportReview; mergedContentSha256: string }
export interface SyncExecutionRequest { operationId: string; importRequest: PortableImportExecuteRequest; expectedContentSha256: string; confirmNoEmbeddedCredentials: boolean; confirmReplaceRemote: boolean }
export interface SyncExecutionView { operationId: string; remoteSource: RemoteImportSource; expectedContentSha256: string; publicationOperationId: string; archiveFrozen: boolean; archiveRemoved: boolean; abandonRequested: boolean; status: OperationStatusResponse; local: PortableImportExecutionView; remote: WebdavUploadView["publication"] }
export interface PortableImportExecuteRequest { operationId: string; plan: PortableImportPlanRequest; reviewSha256: string; credentialOwnerSet: Array<[PortableObjectKind, string]>; projectDirectoryMap: Record<string, string>; acceptUnlinkedCredentials: boolean; remoteSource?: RemoteImportSource }
export interface PortableImportExecutionView { operationId: string; remoteSource: RemoteImportSource | null; archiveSha256: string; backupId: string; stageId: string; publicationId: string; needsArchive: boolean; publicationStarted: boolean; status: OperationStatusResponse; receipt: { operationId: string; requestSha256: string; targetMetadataSha256: string; objectCount: number; committedAt: number } | null }
export interface SnapshotConflict { resourceKind: string; identity: string; incomingHash: string; existingHash: string }
export interface SnapshotPreview { operationId: string; format: string; version: number; providerCount: number; mcpCount: number; promptCount: number; skillCount: number; projectCount: number; conflictList: SnapshotConflict[]; status: string }
export type SnapshotConflictPolicy = "preview_only" | "keep_local" | "ask_each";
export interface SnapshotResolution extends SnapshotConflict { choice: "keep_local" | "replace_local" }
export interface SnapshotImportRequest { operationId: string; archiveBase64: string; archiveSha256: string; conflictPolicy: SnapshotConflictPolicy; resolutionList?: SnapshotResolution[]; previewOnly: boolean; confirm: boolean }
export interface SnapshotImportResult { operationId: string; status: string; importedProviderCount: number; importedMcpCount: number; importedPromptCount: number; importedProjectCount: number; skippedConflictCount: number; replacedCount: number; preview: SnapshotPreview }
export type PricingModelSource = "request" | "response";
export interface RoutingConfig { toolId: ToolId; maxAttempts: number; firstByteTimeoutSeconds: number; idleTimeoutSeconds: number; logicalTimeoutSeconds: number; failoverEnabled: boolean; circuitFailureThreshold: number; circuitSuccessThreshold: number; circuitOpenSeconds: number; halfOpenMaxProbes: number; pricingModelSource: PricingModelSource; revision: number }
export interface RoutingConfigPatch extends Omit<RoutingConfig, "toolId" | "revision"> {}
export interface RoutingQueueMember { provider: Provider; enabled: boolean; revision: number }
export interface RoutingQueueView { config: RoutingConfig; memberList: RoutingQueueMember[] }
export interface RoutingQueueWriteRequest { operationId: string; toolId: ToolId; expectedRevision: number; memberList: Array<{ providerId: string; expectedProviderRevision: number; enabled: boolean }>; confirm: boolean }
export interface RoutingAggregationView { config: RoutingConfig; memberList: RoutingQueueMember[]; defaultProviderId?: string | null; mode: ToolMode; bindingRevision?: number | null }
export interface RoutingAggregationWriteRequest { operationId: string; toolId: ToolId; expectedRevision: number; expectedBindingRevision?: number | null; memberList: Array<{ providerId: string; expectedProviderRevision: number; enabled: boolean }>; defaultProviderId?: string | null; confirm: boolean }
export interface RoutingModelAlias { toolId: ToolId; alias: string; providerId: string; modelId: string; revision: number }
export interface RoutingModelAliasSuggestion { toolId: ToolId; providerId: string; modelId: string; alias: string; isExisting: boolean }
export interface ProviderHealth { toolId: ToolId; providerId: string; state: string; consecutiveFailures: number; consecutiveSuccesses: number; totalRequests: number; failedRequests: number; openedAt?: number | null; lastError?: string | null; updatedAt: number; probeInFlight: boolean }
export interface SkillBinding { toolId: ToolId; targetPath: string; enabled: boolean; syncStatus: "pending" | "synced" | "error" | string; lastSyncedHash?: string | null; lastSyncedAt?: number | null; revision: number }
export interface Skill { skillId: string; name: string; repositoryId?: string | null; repositoryPath?: string | null; sourceUrl?: string | null; installedVersion?: string | null; contentHash?: string | null; enabled: boolean; revision: number; createdAt: number; updatedAt: number; bindingList: SkillBinding[] }
export interface SkillBindingWriteRequest { operationId: string; skillId: string; toolId: ToolId; targetPath: string; expectedRevision: number; expectedBindingExists?: boolean; enabled: boolean; confirm: boolean }
export interface SkillScanResult { operationId: string; discoveredCount: number; updatedCount: number; unchangedCount: number; issueList: Array<{ relativePath: string; code: string }> }
export interface SkillRemoteSearchResult { operationId: string; source: "github" | "skills_sh"; query: string; status: string; totalCount: number; incompleteResults: boolean; candidateList: Array<{ repositoryId: string; fullName: string; repositoryUrl: string; defaultBranch: string; description?: string | null; stars: number; installCount?: number | null; updatedAt?: string | null }>; rateLimitResetAt?: number | null }
export type SkillInstallRequest = { operationId: string; skillId: string; confirm: boolean } & (
  { source: "github_repository"; repositoryId: string; repositoryUrl: string; branch: string; repositoryPath?: string | null; expectedTreeSha?: string | null }
  | { source: "zip_archive"; archiveBase64: string; archiveSha256: string; rootPath?: string | null }
);
export interface SkillGithubDirectoriesRequest { operationId: string; repositoryUrl: string; branch: string }
export interface SkillGithubDirectoriesView extends SkillGithubDirectoriesRequest { treeSha: string; directoryList: string[] }
export interface SkillSourceResolveRequest { operationId: string; candidateId: string }
export interface SkillSourceResolveView extends SkillGithubDirectoriesView { candidateId: string }
export interface SkillInstallResult { operationId: string; skillId: string; repositoryId: string | null; source: "github_repository" | "zip_archive"; sourceUrl: string; branch: string | null; repositoryPath: string | null; installedVersion: string; contentHash: string; fileCount: number; status: string }
export interface SkillRecoveryRequest { operationId: string; installOperationId: string; action: "complete" | "discard"; confirm: boolean }
export interface SkillRecovery { installOperationId: string; skillId: string; state: "published" | "staged" | "partial" | "absent" | "conflict" | "plan_missing"; canComplete: boolean; canDiscard: boolean; issueCode?: string | null; updatedAt: number; pendingRequest?: SkillRecoveryRequest | null }
export interface SkillRecoveryResult { operationId: string; installOperationId: string; outcome: "completed" | "not_published" }
export interface SkillUpdateResult { operationId: string; action: "check" | "apply"; itemList: Array<{ skillId: string; status: string; currentVersion?: string | null; latestVersion?: string | null; errorCode?: string | null }> }
export interface SkillUpdateStatusView { operation: OperationStatusResponse; action: SkillUpdateResult["action"]; targetList: Array<{ skillId: string; expectedRevision: number }> | null; itemList: SkillUpdateResult["itemList"]; canResume: boolean }
export interface SkillSyncRequest { operationId: string; skillId: string; toolId: ToolId; expectedRevision: number; confirm: boolean }
export interface SkillNativeSyncSelection { skillId: string; toolId: ToolId; targetPath: string; expectedSkillRevision: number; expectedBindingRevision: number }
export interface SkillNativeSyncPreview { selection: SkillNativeSyncSelection; sourceHash: string; targetHash: string; observedVersion: string; cliRevision: number | null; enabled: boolean; fileList: Array<{ relativePath: string; action: "add" | "update" | "remove" | "unchanged" }> }
export interface SkillNativeSyncRecovery { operationId: string; selection: SkillNativeSyncSelection; rollback: boolean; confirm: boolean }
export interface SkillSyncResult { operationId: string; status: string }
export interface SkillUpdateRecovery { operationId: string; request: { operationId: string; action: "apply"; targetList: Array<{ skillId: string; expectedRevision: number }>; confirm: boolean }; itemList: SkillUpdateResult["itemList"]; updatedAt: number }
export interface SkillCleanupRecovery { operationId: string; updatedAt: number }
export interface SkillCleanupResult { operationId: string; cleanupOperationId: string; removedCount: number; failedCount: number }
export interface Session { sessionId: string; toolId: ToolId; sourceSessionId: string; projectId?: string | null; projectName?: string | null; directory?: string | null; directoryId?: string | null; title?: string | null; startedAt?: number | null; endedAt?: number | null; inputTokens?: number | null; outputTokens?: number | null; updatedAt: number; messageCount: number; hasMoreMessages: boolean; messageNextCursor?: string | null; messageList: Array<{ messageId: string; sequence: number; messageType: string; content?: string | null; metadataJson: unknown; createdAt?: number | null }> }
export interface SessionMessageQuery { sessionId: string; cursor?: string | null; limit: number; messageQuery?: string | null; messageType?: string | null }
export interface SessionOutlineQuery { sessionId: string; cursor?: string | null; limit: number }
export interface SessionOutlineEntry { messageId: string; sequence: number; messageType: string; summary: string | null; createdAt: number | null }
export interface SessionMessageWindow { sessionId: string; anchorMessageId: string; messageList: Session["messageList"]; hasEarlier: boolean; hasLater: boolean }
export interface SessionQuery { cursor?: string | null; limit: number; tool?: ToolId | null; projectId?: string | null; fromUtc?: number | null; toUtc?: number | null; titleQuery?: string | null; directoryId?: string | null; messageQuery?: string | null; sessionId?: string | null; sourceSessionIdQuery?: string | null }
export interface SessionDirectoryQuery { cursor?: string | null; limit: number; directoryQuery?: string | null }
export interface SessionDirectory { directoryId: string; directory: string; sessionCount: number }
export interface SessionIndexRequest { operationId: string; toolId: ToolId; relativePath: string; confirm: boolean }
export interface SessionIndexTaskView { request: SessionIndexRequest; status: OperationStatusResponse; result?: SessionIndexResult | null }
export interface SessionIndexResult { operationId: string; filePath: string; status: "indexed" | "pending" | "error" | "missing"; indexedMessageCount: number; byteOffset: number; hasMore: boolean; errorOffset?: number | null }
export interface SessionFileView { filePath: string; toolId?: ToolId | null; fileSize: number; modifiedAt?: number | null; byteOffset: number; indexStatus: "unindexed" | "indexed" | "pending" | "error" | "missing"; lastError?: string | null; exists: boolean }
export interface SessionDiscoveryFailure { source: "internal_sessions" | "claude_code" | "codex" | "gemini_cli"; errorCode: string; entryId?: string | null }
export interface SessionDiscoveryReport { fileList: SessionFileView[]; failureList: SessionDiscoveryFailure[] }
export type SessionDeleteScope = "indexed_sessions" | "source_files";
export interface SessionDeleteRequest { operationId: string; sessionIdList: string[]; indexScope: SessionDeleteScope; expectedScopeSha256: string; confirm: boolean }
export interface SessionDeletePreview { indexScope: SessionDeleteScope; sessionCount: number; messageCount: number; sourceFileCount: number; sourcePathList: string[]; scopeSha256: string }
export interface SessionDeleteTaskView { operation: OperationStatusResponse; request: SessionDeleteRequest | null; preview: SessionDeletePreview | null; result: { deletedCount: number; indexScope: SessionDeleteScope } }
export interface SessionRestoreCommand { sessionId: string; toolId: ToolId; toolVersion: string; executableSource: "path" | "agent_dock"; managedRevision?: number | null; managedArtifactOperationId?: string | null; executable: string; argumentList: string[]; workingDirectory?: string | null; commandLine: string }
export interface SessionExportArtifact { fileName: string; content: string; contentHash: string; byteSize: number }
export interface SessionExportTaskResult { operationId: string; artifact: SessionExportArtifact }
export interface UsageSummary { requestCount: number; attemptCount: number; successCount: number; failedCount: number; outcomeSampleCount: number; failureRate?: number | null; cacheHitRate?: number | null; outputTokensPerSecond?: number | null; outputRateSampleCount: number; inputTokens?: number | null; outputTokens?: number | null; cacheReadTokens?: number | null; cacheWriteTokens?: number | null; costNanoUsd?: string | null; unknownUsageAttemptCount: number; unpricedAttemptCount: number; latencyAverageMs?: number | null; firstByteAverageMs?: number | null }
export interface UsageTrendPoint { usageDate: string; requestCount: number; attemptCount: number; successCount: number; inputTokens?: number | null; outputTokens?: number | null; costNanoUsd?: string | null; unknownUsageAttemptCount: number; unpricedAttemptCount: number; latencyAverageMs?: number | null; firstByteAverageMs?: number | null; outputTokensPerSecond?: number | null; outputRateSampleCount: number; outcomeSampleCount: number; cacheSampleCount: number; failureRate?: number | null; cacheHitRate?: number | null }
export interface Pricing { providerId: string | null; modelRecordId: string | null; modelId: string; displayName: string; inputPriceNanoUsd: number | null; outputPriceNanoUsd: number | null; cacheReadPriceNanoUsd: number | null; cacheWritePriceNanoUsd: number | null; effectiveInputPriceNanoUsd: number | null; effectiveOutputPriceNanoUsd: number | null; effectiveCacheReadPriceNanoUsd: number | null; effectiveCacheWritePriceNanoUsd: number | null; priceSource: string; revision: number; updatedAt: number | null }
export interface PricingPatch { providerId?: string | null; modelRecordId?: string | null; modelId: string; displayName: string; inputPriceNanoUsd: number | null; outputPriceNanoUsd: number | null; cacheReadPriceNanoUsd: number | null; cacheWritePriceNanoUsd: number | null; expectedRevision: number; confirm: boolean }
export interface PricingUpdateTaskView { operation: OperationStatusResponse; request: PricingPatch | null; result: Pricing }
export interface PriceImportCandidate { sourceProviderId: string; modelId: string; displayName: string; inputPriceNanoUsd: string | null; outputPriceNanoUsd: string | null; cacheReadPriceNanoUsd: string | null; cacheWritePriceNanoUsd: string | null; state: "ready" | "conflict" | "protected" | "unchanged" | "unsupported"; reason: string | null; localRevision: number | null }
export interface PriceImportPreview { operationId: string; sourceUrl: string; sourceHash: string; fetchedAt: number; candidateList: PriceImportCandidate[] }
export interface PriceImportRequest { operationId: string; previewId: string; sourceHash: string; selectionList: Array<{ sourceProviderId: string; modelId: string }>; confirm: boolean }
export interface PriceImportResult { operationId: string; previewId: string; sourceUrl: string; sourceHash: string; importedList: Array<{ sourceProviderId: string; modelId: string; revision: number }>; skippedCount: number }
export interface PriceImportPreviewTaskView { operation: OperationStatusResponse; result: PriceImportPreview }
export interface PriceImportTaskView { operation: OperationStatusResponse; request: PriceImportRequest | null; result: PriceImportResult }
export interface PriceImportSource { sourceUrl: string; sourceHash: string; sourceProviderId: string; importedAt: number }
export type UsageDataSource = "routing" | "claude_session" | "codex_session" | "gemini_session";
export interface UsageQuery { cursor?: string | null; limit: number; fromUtc?: number | null; toUtc?: number | null; tool?: ToolId | null; providerId?: string | null; modelId?: string | null; dataSource?: UsageDataSource | null }
export interface RequestLog { attemptId: string; requestId: string; toolId: ToolId; dataSource: string; sessionId?: string | null; providerId?: string | null; requestedModel?: string | null; actualModel?: string | null; pricingModel?: string | null; isFinalAttempt: boolean; requestOutcome?: "success" | "failure" | "unknown" | "cancelled" | null; requestErrorCode?: string | null; attemptNumber: number; dispatchState: "not_dispatched" | "dispatched" | "responded" | "unknown"; requestLatencyMs?: number | null; requestFirstByteMs?: number | null; isSuccess?: boolean | null; statusCode?: number | null; inputTokens?: number | null; outputTokens?: number | null; cacheReadTokens?: number | null; cacheWriteTokens?: number | null; latencyMs?: number | null; firstByteMs?: number | null; costNanoUsd?: string | null; pricingStatus: string; pricingReason?: string | null; errorCode?: string | null; errorSummary?: string | null; createdAt: number }
export interface UsageRequestDetailView { anchorAttemptId: string; requestId: string; attemptList: RequestLog[]; hasFinalAttempt: boolean; outputTokensPerSecond?: number | null }
export interface OperationStatusResponse {
  operationId: string; operationKind: "config_publish" | "credential" | "mcp_sync" | "prompt_sync" | "skill_install" | "skill_sync" | "session_delete" | "session_index" | "backup" | "sync" | "cli" | "quota";
  ownerKind: "app" | "tool" | "provider" | "mcp" | "prompt" | "skill" | "session" | "project" | "sync"; ownerId?: string | null;
  status: "accepted" | "running" | "committed" | "completed" | "not_published" | "rolled_back" | "cancel_requested" | "cancelled" | "recovery_required" | "failed";
  phase?: string | null; result?: "committed" | "not_published" | "rolled_back" | null; progressCurrent: number; progressTotal?: number | null;
  cancellable: boolean; cancelRequested: boolean; recoveryState: "none" | "pending" | "required" | "completed"; errorCode?: string | null;
  files: Array<{ pathId: string; beforeHash?: string | null; actualHash?: string | null; afterHash: string; state: "planned" | "staged" | "published" | "before" | "after" | "missing" | "conflict" | "recovery_required" }>;
  revision?: number | null; cleanupStatus: "none" | "pending" | "completed" | "failed"; remoteEtag?: string | null; remoteManifestHash?: string | null;
  runtimeStatus: "unknown" | "listening" | "not_listening" | "tool_not_confirmed" | "restart_required" | "error";
}
export interface OperationAccepted { operationId: string; status: string }
export type ProviderProbeProfile = "text" | "text_and_tools" | "text_and_streaming_tools";
export type ProviderAccountKind = "unknown" | "api_service" | "official_subscription" | "local_service";
export type ProviderQualificationAction = { action: "declare"; accountKind: ProviderAccountKind } | { action: "grant"; probeOperationId: string } | { action: "revoke"; modelId: string };
export interface ProviderQualificationRequest { operationId: string; providerId: string; expectedProviderRevision: number; expectedRevision: number; change: ProviderQualificationAction; confirm: boolean }
export interface ProviderQualificationView { providerId: string; revision: number; accountKind: ProviderAccountKind; modelList: Array<{ modelId: string; probeOperationId: string; checkedAt: number; expiresAt: number; isEffective: boolean }>; recentProbeList: ProviderProbeOutcome[] }
export interface ProviderProbeRequest { profile?: ProviderProbeProfile; operationId: string; providerId: string; expectedRevision: number; modelId: string; timeoutSeconds: number; confirm: boolean }
export interface ProviderProbeOutcome { profile?: ProviderProbeProfile; operationId: string; providerId: string; providerRevision: number; modelId: string; protocol: Provider["protocol"]; status: "passed" | "failed" | "cancelled" | "interrupted"; checkedAt: number; durationMs: number | null; completedStepCount: number; responseStatus: number | null; errorCode: string | null }
export interface RouteTokenStatus { toolId: ToolId; revision: number | null; authMode: "header_token" | "api_key_token"; state: "absent" | "ready" | "unreadable" | "recovery_required"; pendingOperationId: string | null }
export interface RouteTokenWriteRequest { operationId: string; toolId: ToolId; expectedRevision: number | null; confirm: boolean }
export interface RouteTokenWriteView { operationId: string; toolId: ToolId; revision: number; cleanupRequired: boolean }
export interface ToolPendingOperationView { operation: OperationStatusResponse; toolId: ToolId; operationType: string }
export interface SyncStatusView {
  syncId: string; direction?: "pull" | "push" | "bidirectional" | null; targetId?: string | null;
  status: string; remoteEtag?: string | null; manifestHash?: string | null;
  cursorSummary: { phase?: string | null; progressCurrent: number; progressTotal?: number | null; resumable: boolean };
  conflictCount: number; lastError?: string | null;
}
export type SyncDirection = "pull" | "push" | "bidirectional";
export type SyncConflictPolicy = "preview_only" | "keep_local" | "replace_local" | "ask_each";
export type SyncTarget = { kind: "webdav" | "s3"; targetId: string };
export interface SyncRequest { operationId: string; expectedRevision: number; direction: SyncDirection; conflictPolicy: SyncConflictPolicy; target: SyncTarget; snapshotId: string; confirm: boolean }
export interface SyncPreview { operationId: string; direction: SyncDirection; conflictPolicy: SyncConflictPolicy; targetId: string; snapshotId: string; status: "remote_empty" | "remote_identity_matches" | "conflicts_detected"; conflictCount: number; manifestHash: string | null; remoteSnapshotId: string | null; localContentSha256: string }
export type CliExecutable = "claude_code" | "codex" | "gemini_cli";
export interface CliCandidateView { installPathId: string; displayPath: string; launcherKind: "native_executable" | "command_script" | "unix_entry"; permissionStatus: string; source: "path" | "agent_dock" }
export interface CliManagedView { artifactOperationId: string; previousArtifactOperationId: string | null; revision: number; declaredVersion: string | null; status: "files_verified" | "runtime_verified" | "verification_failed"; errorCode: string | null }
export type CliLatestView = { packageName: string; sourceUrl: string; checkedAt: number } & ({ status: "available"; version: string } | { status: "failed"; errorCode: string });
export interface CliView { executable: CliExecutable; discoveryStatus: "found" | "not_found" | "duplicate" | string; installPathId?: string | null; version?: string | null; channel?: "stable" | null; permissionStatus: string; updateStatus: string; candidateCount: number; candidateList: CliCandidateView[]; lastError?: string | null; latest?: CliLatestView | null; managed?: CliManagedView | null }
export interface CliPage { items: CliView[]; nextCursor?: string | null; hasMore: boolean }
export interface CliInstallRequest { operationId: string; executable: CliExecutable; channel: "stable"; argumentList: Array<{ value: string }>; timeoutSeconds: number; sourceId: string; confirm: boolean }
export interface CliUpdateRequest { operationId: string; executable: CliExecutable; channel: "stable"; candidatePathId: string; argumentList: Array<{ value: string }>; timeoutSeconds: number; targetVersion?: string | null; sourceId?: string | null; confirm: boolean }
export interface CliOperationResult { operationId: string; status: string }
export interface CliManagedInstallRequest { operationId: string; expectedRevision: number; confirm: boolean }
export type CliInstallIntent = "install" | "upgrade" | "restore_previous";
export interface CliSelectionView { revision: number; selection: { artifactOperationId: string; previousArtifactOperationId: string | null } | null }
export interface CliManagedInstallView {
  intent: CliInstallIntent;
  currentDeclaredVersion: string | null;
  operation: OperationStatusResponse;
  release: { version: string; artifactList: Array<{ kind: "codex" | "command_runner" | "sandbox_setup"; size: number; sha256: string }> };
  expectedRevision: number;
  reviewExpiresAt: number;
  selection: CliSelectionView | null;
}
export interface CliInstallPage { items: CliManagedInstallView[]; nextCursor: string | null; hasMore: boolean }
export type CliBatchItemStatus = "pending_review" | "ready" | "running" | "completed" | "up_to_date" | "unsupported" | "failed" | "cancelled";
export interface CliBatchView { operation: OperationStatusResponse; revision: number; stage: "review" | "apply"; itemList: Array<{ executable: CliExecutable; operationId: string; status: CliBatchItemStatus; errorCode: string | null; noUpdate: { selection: CliSelectionView; currentVersion: string; latestVersion: string; checkedAt: number } | null; task: CliManagedInstallView | null }> }
export interface BackupCleanupRequest { operationId: string; confirm: boolean }
export interface BackupCleanupResult { operationId: string; removedCount: number; removedBytes: number; remainingBytes: number; protectedCount: number; failedCount: number }
export interface ToolBackupCleanupResult extends BackupCleanupResult {}
export interface BackupView { backupId: string; backupType: string; operationId?: string | null; sourcePathId?: string | null; contentHash: string; fileSize: number; storageFormat: string; keyWrapMode: string; verifiedAt?: number | null; createdAt: number }
export interface BackupStorageUsage { totalBytes: number; fileCount: number; issueCount: number }
export interface DatabaseRecoveryCandidate { backupId: string; relativePath: string; contentHash?: string | null; fileSize: number; createdAt: number; status: "valid" | "invalid" | string; reason?: string | null }
export interface DatabaseRecoveryRequest { operationId: string; backupId: string; target: "primary_database"; confirm: boolean }
export interface DatabaseRecoveryResult { operationId: string; backupId: string; status: string; requiresRestart: boolean; candidateHash: string; quarantined: boolean }

export function errorMessage(error: unknown): string {
  if (typeof error === "object" && error !== null && "message" in error && typeof error.message === "string") return error.message;
  return "操作失败，请重新加载后重试";
}

function portableImportFrame(request: unknown, archive: Uint8Array): Uint8Array {
  const parameterArray = new TextEncoder().encode(JSON.stringify(request));
  if (parameterArray.byteLength > 4 * 1024 * 1024 || archive.byteLength > 64 * 1024 * 1024) throw new Error("导入参数或归档超过大小限制");
  const frameArray = new Uint8Array(4 + parameterArray.byteLength + archive.byteLength);
  new DataView(frameArray.buffer).setUint32(0, parameterArray.byteLength, true);
  frameArray.set(parameterArray, 4);
  frameArray.set(archive, 4 + parameterArray.byteLength);
  return frameArray;
}

export const api = {
  reviewPortableExport: (operationId: string) => invoke<PortableExportReview>("portable_snapshot_export_review", { operationId }),
  downloadPortableExport: (request: PortableExportRequest) => invoke<ArrayBuffer>("portable_snapshot_export_download", { request }),
  syncTargets: () => invoke<SyncTargetView[]>("sync_target_list"),
  probeSyncTarget: (request: WebdavProbeRequest) => invoke<WebdavProbeOutcome>("sync_target_probe", { request }),
  probeS3SyncTarget: (request: S3ProbeRequest) => invoke<S3ProbeOutcome>("sync_target_s3_probe", { request }),
  reviewWebdavSnapshot: (request: WebdavProbeRequest) => invoke<WebdavSnapshotReview>("webdav_snapshot_review", { request }),
  downloadWebdavSnapshot: (request: WebdavSnapshotDownloadRequest) => invoke<ArrayBuffer>("webdav_snapshot_download", { request }),
  reviewS3Snapshot: (request: S3ProbeRequest) => invoke<S3SnapshotReview>("s3_snapshot_review", { request }),
  downloadS3Snapshot: (request: S3SnapshotDownloadRequest) => invoke<ArrayBuffer>("s3_snapshot_download", { request }),
  startS3Upload: (request: S3UploadRequest) => invoke<S3UploadView>("s3_upload_start", { request }),
  s3UploadStatus: (operationId: string) => invoke<S3UploadView>("s3_upload_status", { operationId }),
  pendingS3Uploads: () => invoke<S3UploadView[]>("s3_upload_pending"),
  resumeS3Upload: (operationId: string) => invoke<S3UploadView>("s3_upload_resume", { operationId, confirm: true }),
  startWebdavUpload: (request: WebdavUploadRequest) => invoke<WebdavUploadView>("webdav_upload_start", { request }),
  webdavUploadStatus: (operationId: string) => invoke<WebdavUploadView>("webdav_upload_status", { operationId }),
  pendingWebdavUploads: () => invoke<WebdavUploadView[]>("webdav_upload_pending"),
  resumeWebdavUpload: (operationId: string) => invoke<WebdavUploadView>("webdav_upload_resume", { operationId, confirm: true }),
  syncArchives: (cursor: string | null = null, limit = 50) => invoke<SyncArchivePage>("sync_archive_list", { cursor, limit }),
  syncIncoming: (cursor: string | null = null, limit = 50) => invoke<IncomingPage>("sync_incoming_list", { cursor, limit }),
  cleanupSyncIncoming: (request: IncomingCleanupRequest) => invoke<IncomingCleanupView>("sync_incoming_cleanup", { request }),
  syncIncomingCleanupStatus: (operationId: string) => invoke<IncomingCleanupView>("sync_incoming_cleanup_status", { operationId }),
  pendingSyncIncomingCleanups: () => invoke<IncomingCleanupView[]>("sync_incoming_cleanup_pending"),
  resumeSyncIncomingCleanup: (operationId: string) => invoke<IncomingCleanupView>("sync_incoming_cleanup_resume", { operationId, confirm: true }),
  cleanupSyncArchive: (request: ArchiveCleanupRequest) => invoke<ArchiveCleanupView>("sync_archive_cleanup", { request }),
  syncArchiveCleanupStatus: (operationId: string) => invoke<ArchiveCleanupView>("sync_archive_cleanup_status", { operationId }),
  pendingSyncArchiveCleanups: () => invoke<ArchiveCleanupView[]>("sync_archive_cleanup_pending"),
  resumeSyncArchiveCleanup: (operationId: string) => invoke<ArchiveCleanupView>("sync_archive_cleanup_resume", { operationId, confirm: true }),
  cleanupRemoteArchive: (request: RemoteArchiveCleanupRequest) => invoke<RemoteArchiveCleanupView>("sync_archive_remote_cleanup", { request }),
  remoteArchiveCleanupStatus: (operationId: string) => invoke<RemoteArchiveCleanupView>("sync_archive_remote_cleanup_status", { operationId }),
  pendingRemoteArchiveCleanups: () => invoke<RemoteArchiveCleanupView[]>("sync_archive_remote_cleanup_pending"),
  resumeRemoteArchiveCleanup: (operationId: string) => invoke<RemoteArchiveCleanupView>("sync_archive_remote_cleanup_resume", { operationId, confirm: true }),
  saveSyncTarget: (request: SyncTargetWriteRequest) => invoke<SyncTargetView>("sync_target_save", { request }),
  deleteSyncTarget: (request: SyncTargetDeleteRequest) => invoke<SyncCredentialUpdateView>("sync_target_delete", { request }),
  syncCredentialPrepare: (request: { targetId: string; expectedRevision: number; slot: string }) => invoke<string>("sync_credential_input_prepare", { request }),
  syncCredentialStatus: (targetId: string) => invoke<SyncCredentialStatusView>("sync_credential_status", { targetId }),
  syncCredentialUpdate: (request: SyncCredentialUpdateRequest) => invoke<SyncCredentialUpdateView>("sync_credential_update", { request }),
  syncCredentialRecover: () => invoke<{ completedCount: number; pendingCount: number }>("sync_credential_recover", { confirm: true }),
  isDesktop: isTauri,
  initialize: () => invoke<PathsView>("app_initialize"),
  providers: (query?: string, cursor?: string | null) => invoke<Page<Provider>>("provider_list", { query: query || null, cursor: cursor ?? null, limit: 200 }),
  exportProviders: () => invoke<ProviderExport>("provider_export"),
  importProviders: (request: { operationId: string; snapshot: ProviderExport; confirm: boolean }) => invoke<ProviderImportResult>("provider_import", { request }),
  deepLinkPreview: (url: string) => invoke<DeepLinkPreview>("deep_link_preview", { url }),
  deepLinkImport: (operationId: string, url: string) => invoke<unknown>("deep_link_import", { operationId, url, confirm: true }),
  deepLinkCurrent: async () => isTauri() ? getCurrentDeepLink() : null,
  onDeepLink: async (handler: (urls: string[]) => void) => isTauri() ? onOpenUrl(handler) : () => {},
  providerPresets: (query?: string) => invoke<ProviderPreset[]>("provider_preset_list", { query: query || null }),
  applyProviderPreset: (request: ProviderPresetApplyRequest) => invoke<Provider>("provider_preset_apply", { request }),
  previewProviderPresetUpdate: (providerId: string) => invoke<ProviderPresetUpdatePreview | null>("provider_preset_update_preview", { providerId }),
  updateProviderPreset: (request: ProviderPresetUpdateRequest) => invoke<Provider>("provider_preset_update", { request }),
  getProvider: (providerId: string) => invoke<Provider>("provider_get", { providerId }),
  saveProvider: (request: ProviderWriteRequest) => invoke<Provider>(request.providerId ? "provider_update" : "provider_create", { request }),
  deleteProvider: (request: ProviderDeleteRequest) => invoke<void>("provider_delete", { request }),
  testProviderConnection: (request: ConnectionTestRequest) => invoke<ConnectionTestResult>("provider_test_connection", { request }),
  probeProviderProtocol: (request: ProviderProbeRequest) => invoke<OperationAccepted>("provider_protocol_probe", { request }),
  providerProbeResult: (operationId: string) => invoke<ProviderProbeOutcome | null>("provider_protocol_probe_result", { operationId }),
  providerQualification: (providerId: string) => invoke<ProviderQualificationView>("provider_qualification_get", { providerId }),
  changeProviderQualification: (request: ProviderQualificationRequest) => invoke<ProviderQualificationView>("provider_qualification_change", { request }),
  providerSwitch: (providerId: string, toolId: ToolId) => invoke<{ operationId: string; status: string }>("provider_switch", { providerId, toolId, confirm: true }),
  credentialStatus: (providerId: string) => invoke<CredentialProviderStatus>("credential_status", { providerId }),
  credentialPrepare: (request: CredentialInputRequest) => invoke<string>("credential_input_prepare", { request }),
  credentialUpload: (inputHandle: string, byteArray: Uint8Array) => invoke<void>("credential_input_upload", byteArray, { headers: { "x-agent-dock-input": inputHandle } }),
  credentialCancel: (inputHandle: string) => invoke<void>("credential_input_cancel", { inputHandle }),
  credentialUpdate: (request: CredentialUpdateRequest) => invoke<CredentialUpdateView>("credential_update", { request }),
  credentialRecover: () => invoke<{ completedCount: number; pendingCount: number }>("credential_recover", { confirm: true }),
  mcpCredentialStatus: (mcpId: string) => invoke<McpCredentialStatus>("mcp_credential_status", { mcpId }),
  mcpCredentialPrepare: (request: McpCredentialInputRequest) => invoke<string>("mcp_credential_input_prepare", { request }),
  mcpCredentialUpdate: (request: McpCredentialUpdateRequest) => invoke<McpCredentialUpdateView>("mcp_credential_update", { request }),
  mcpCredentialRecover: () => invoke<{ completedCount: number; pendingCount: number }>("mcp_credential_recover", { confirm: true }),
  reorderProviders: (itemList: Array<{ providerId: string; expectedRevision: number }>) => invoke<Provider[]>("provider_reorder", { request: { operationId: crypto.randomUUID(), itemList, confirm: true } }),
  detectTools: () => invoke<ToolDetection[]>("tool_detect"),
  toolPendingOperations: () => invoke<ToolPendingOperationView[]>("tool_pending_operations"),
  toolRecoverPending: (operationId: string) => invoke<OperationAccepted>("tool_recover_pending", { request: { operationId, confirm: true } }),
  toolReadConfig: (toolId: ToolId) => invoke<ToolConfigReadView>("tool_read_config", { toolId }),
  toolPreviewConfig: (request: { toolId: ToolId; expectedConfigHash: string; expectedCliRevision?: number | null; patchList: ToolConfigFieldPatch[] }) => invoke<ToolConfigPreviewView>("tool_preview_config", { request }),
  toolPublishConfig: (request: ToolConfigPublishRequest) => invoke<OperationAccepted>("tool_publish_config", { request }),
  providerDirectPreview: (selection: DirectProviderSelection) => invoke<DirectProviderPreview>("provider_direct_preview", { selection }),
  providerDirectSwitch: (request: DirectProviderSwitchRequest) => invoke<OperationAccepted>("provider_direct_switch", { request }),
  toolSetMode: (request: ConfigWriteRequest) => invoke<OperationAccepted>("tool_set_mode", { request }),
  toolBinding: (toolId: ToolId) => invoke<ToolBinding>("tool_get_binding", { toolId }),
  paths: () => invoke<PathsView>("app_get_paths"),
  openDirectory: (directory: "config" | "backups" | "logs" | "skills" | "sessions") => invoke<void>("app_open_directory", { directory }),
  runtime: () => invoke<RuntimeStatusView>("app_get_runtime_status"),
  hermesMemory: () => invoke<HermesMemoryView>("hermes_memory_read"),
  hermesMemoryStatus: (operationId: string) => invoke<{ operation: OperationStatusResponse; kind: HermesMemoryKind; pathId: string; expectedHash: string | null; contentHash: string }>("hermes_memory_status", { operationId }),
  hermesMemoryWrite: (request: { operationId: string; kind: "memory" | "user"; expectedHash?: string | null; content: string; confirm: boolean }) => invoke<HermesMemoryWriteResult>("hermes_memory_write", { request }),
  quota: (providerId: string) => invoke<QuotaView>("quota_get", { providerId }),
  refreshQuota: (request: QuotaRefreshRequest) => invoke<OperationAccepted>("quota_refresh", { request }),
  quotaRefreshStatus: (operationId: string) => invoke<QuotaRefreshView>("quota_refresh_status", { operationId }),
  quotaRefreshLatest: (providerId: string) => invoke<QuotaRefreshView | null>("quota_refresh_latest", { providerId }),
  accountAuthenticate: (request: AccountAuthenticateRequest) => invoke<AccountOperationResult>("account_authenticate", { request }),
  accountRefresh: (request: AccountRefreshRequest) => invoke<AccountOperationResult>("account_refresh", { request }),
  operationStatus: (operationId: string) => invoke<OperationStatusResponse>("operation_status", { operationId }),
  previewNativeMcp: (byteArray: Uint8Array) => invoke<NativeMcpPreview>("mcp_native_import_preview", byteArray),
  previewCodexMcp: (byteArray: Uint8Array) => invoke<NativeMcpPreview>("mcp_codex_import_preview", byteArray),
  discoverNativeMcp: (toolId: ToolId) => invoke<NativeMcpDiscoveryPreview>("mcp_native_discover_preview", { toolId }),
  executeNativeMcp: (request: NativeMcpImportRequest) => invoke<NativeMcpImportResult>("mcp_native_import_execute", { request }),
  discardNativeMcp: (previewId: string) => invoke<void>("mcp_native_import_discard", { previewId }),
  pendingNativeMcp: () => invoke<OperationStatusResponse[]>("mcp_native_import_pending"),
  recoverNativeMcp: (operationId: string) => invoke<number>("mcp_native_import_recover", { operationId, confirm: true }),
  cancelOperation: (operationId: string) => invoke<OperationStatusResponse>("task_cancel", { operationId }),
  syncStatus: (operationId: string) => invoke<SyncStatusView>("sync_status", { operationId }),
  syncPreview: (request: SyncRequest) => invoke<SyncPreview>("sync_preview", { request }),
  syncExecute: (request: SyncRequest) => invoke<OperationAccepted>("sync_execute", { request }),
  cliList: (query?: { executable?: CliExecutable | null; candidatePathId?: string | null; cursor?: string | null; limit?: number }) => invoke<CliPage>("cli_list", { query: { executable: query?.executable ?? null, candidatePathId: query?.candidatePathId ?? null, cursor: query?.cursor ?? null, limit: query?.limit ?? 50 } }),
  cliCheckUpdate: (query?: { executable?: CliExecutable | null; candidatePathId?: string | null; cursor?: string | null; limit?: number }) => invoke<CliPage>("cli_check_update", { query: { executable: query?.executable ?? null, candidatePathId: query?.candidatePathId ?? null, cursor: query?.cursor ?? null, limit: query?.limit ?? 50 } }),
  cliCheckLatest: (operationId: string, query?: { executable?: CliExecutable; candidatePathId?: string }) => invoke<CliPage>("cli_check_latest", { request: { operationId, query: { executable: query?.executable ?? null, candidatePathId: query?.candidatePathId ?? null, cursor: null, limit: 50 } } }),
  cliCancelCheck: (operationId: string) => invoke<boolean>("cli_cancel_check", { operationId }),
  cliInstall: (request: CliInstallRequest) => invoke<CliOperationResult>("cli_install", { request }),
  cliManagedInstallReview: (operationId: string, intent: CliInstallIntent = "install") => invoke<CliManagedInstallView>("cli_managed_install_review", { operationId, intent }),
  cliManagedInstallStart: (request: CliManagedInstallRequest) => invoke<CliManagedInstallView>("cli_managed_install_start", { request }),
  cliManagedInstallResume: (request: CliManagedInstallRequest) => invoke<CliManagedInstallView>("cli_managed_install_resume", { request }),
  cliManagedInstallStatus: (operationId: string) => invoke<CliManagedInstallView>("cli_managed_install_status", { operationId }),
  cliManagedInstallList: (cursor: string | null = null, pendingOnly = true) => invoke<CliInstallPage>("cli_managed_install_list", { cursor, limit: 20, pendingOnly }),
  cliManagedInstallCancel: (operationId: string) => invoke<CliManagedInstallView>("cli_managed_install_cancel", { operationId }),
  cliBatchReview: (request: { operationId: string; executableList: CliExecutable[] }) => invoke<CliBatchView>("cli_batch_review", { request }),
  cliBatchStart: (request: CliManagedInstallRequest, resume: boolean) => invoke<CliBatchView>("cli_batch_start", { request, resume }),
  cliBatchStatus: (operationId: string) => invoke<CliBatchView>("cli_batch_status", { operationId }),
  cliBatchList: (cursor: string | null = null, pendingOnly = false) => invoke<Page<CliBatchView>>("cli_batch_list", { cursor, limit: 20, pendingOnly }),
  cliBatchCancel: (operationId: string) => invoke<CliBatchView>("cli_batch_cancel", { operationId }),
  cliUpdate: (request: CliUpdateRequest) => invoke<CliOperationResult>("cli_update", { request }),
  wslDiscover: () => invoke<WslDiscoveryView>("wsl_discover"),
  wslPreviewPath: (request: { distributionId: string; linuxPath: string }) => invoke<WslPathPreviewView>("wsl_preview_path", { request }),
  cleanupBackups: (request: BackupCleanupRequest) => invoke<BackupCleanupResult>("backup_cleanup", { request }),
  cleanupToolBackups: (request: BackupCleanupRequest) => invoke<ToolBackupCleanupResult>("backup_cleanup_tool", { request }),
  backups: () => invoke<Page<BackupView>>("backup_list", { request: { cursor: null, limit: 200, backupType: "database" } }),
  backupPendingOperations: () => invoke<OperationStatusResponse[]>("backup_pending_operations"),
  backupStorageUsage: () => invoke<BackupStorageUsage>("backup_storage_usage"),
  databaseRecoveryCandidates: () => invoke<DatabaseRecoveryCandidate[]>("backup_recovery_candidates"),
  databaseRestore: (request: DatabaseRecoveryRequest) => invoke<DatabaseRecoveryResult>("backup_restore", { request }),
  createBackup: () => invoke<BackupView>("backup_create", { request: { operationId: crypto.randomUUID(), backupType: "database", confirm: true } }),
  settings: () => invoke<SettingsView>("settings_get"),
  saveSettings: (request: SettingsWriteRequest) => invoke<SettingsView>("settings_update", { request }),
  mcps: (query?: string, cursor?: string | null) => invoke<Page<Mcp>>("mcp_list", { request: { query: query || null, cursor: cursor ?? null, limit: 200 } satisfies McpListRequest }),
  mcp: (mcpId: string) => invoke<Mcp>("mcp_get", { mcpId }),
  mcpToolSyncPreview: (selection: McpToolSyncSelection) => invoke<McpToolSyncPreview>("mcp_tool_sync_preview", { selection }),
  mcpToolOperationStatus: (operationId: string, toolId: ToolId, mcpId: string | null) => invoke<OperationStatusResponse>("mcp_tool_operation_status", { operationId, toolId, mcpId }),
  mcpToolSyncExecute: (request: McpToolSyncRequest) => invoke<OperationAccepted>("mcp_tool_sync_execute", { request }),
  mcpToolBatchPreview: (selection: McpToolBatchSelection) => invoke<McpToolBatchPreview>("mcp_tool_batch_preview", { selection }),
  mcpToolBatchExecute: (request: McpToolBatchRequest) => invoke<OperationAccepted>("mcp_tool_batch_execute", { request }),
  exportMcps: () => invoke<McpExport>("mcp_snapshot_export"),
  importMcps: (request: { operationId: string; snapshot: McpExport; confirm: boolean }) => invoke<McpImportResult>("mcp_snapshot_import", { request }),
  saveMcp: (request: McpWriteRequest) => invoke<Mcp>("mcp_save", { request }),
  setMcpEnabled: (request: { operationId: string; mcpId: string; toolId: ToolId; expectedRevision: number; enabled: boolean; confirm: boolean }) => invoke<Mcp>("mcp_set_enabled", { request }),
  setMcpBindingsEnabled: (request: { operationId: string; mcpId: string; bindingList: Array<{ toolId: ToolId; expectedRevision: number }>; enabled: boolean; confirm: boolean }) => invoke<Mcp>("mcp_set_bindings_enabled", { request }),
  mcpSync: (request: { operationId: string; mcpId: string; toolId: ToolId; expectedRevision: number; confirm: boolean }) => invoke<{ operationId: string; status: string }>("mcp_sync", { request }),
  deleteMcp: (mcpId: string, expectedRevision: number) => invoke<void>("mcp_delete", { operationId: crypto.randomUUID(), mcpId, expectedRevision, confirm: true }),
  prompts: (query?: string, cursor?: string | null) => invoke<Page<Prompt>>("prompt_list", { request: { query: query || null, cursor: cursor ?? null, limit: 200 } }),
  prompt: (promptId: string) => invoke<Prompt>("prompt_get", { promptId }),
  promptToolSyncPreview: (selection: PromptSyncSelection) => invoke<PromptSyncPreview>("prompt_tool_sync_preview", { selection }),
  promptNativePreview: (selection: PromptSyncSelection) => invoke<PromptNativePreview>("prompt_native_preview", { selection }),
  promptNativeImport: (request: PromptSyncRequest) => invoke<OperationAccepted>("prompt_native_import", { request }),
  promptNativeStatus: (operationId: string) => invoke<OperationStatusResponse>("prompt_native_status", { operationId }),
  promptOperationStatus: (operationId: string, selection: PromptSyncSelection, operationType: "tool_sync" | "native_import" | "source_reimport") => invoke<OperationStatusResponse>("prompt_operation_status", { operationId, selection, operationType }),
  promptSourcePreview: (selection: PromptSyncSelection) => invoke<PromptSourcePreview>("prompt_source_preview", { selection }),
  promptSourceReimport: (request: PromptSyncRequest) => invoke<PromptSourceResult>("prompt_source_reimport", { request }),
  promptToolSyncExecute: (request: PromptSyncRequest) => invoke<OperationAccepted>("prompt_tool_sync_execute", { request }),
  exportPrompts: () => invoke<PromptExport>("prompt_snapshot_export"),
  importPrompts: (request: { operationId: string; snapshot: PromptExport; confirm: boolean }) => invoke<PromptImportResult>("prompt_snapshot_import", { request }),
  savePrompt: (request: PromptWriteRequest) => invoke<Prompt>("prompt_save", { request }),
  setPromptEnabled: (request: { operationId: string; promptId: string; toolId: ToolId; targetPath: string; expectedRevision: number; enabled: boolean; confirm: boolean }) => invoke<Prompt>("prompt_set_enabled", { request }),
  setPromptBindingsEnabled: (request: { operationId: string; promptId: string; bindingList: Array<{ toolId: ToolId; targetPath: string; expectedRevision: number }>; enabled: boolean; confirm: boolean }) => invoke<Prompt>("prompt_set_bindings_enabled", { request }),
  deletePrompt: (promptId: string, expectedRevision: number) => invoke<void>("prompt_delete", { operationId: crypto.randomUUID(), promptId, expectedRevision, confirm: true }),
  projects: (query?: string, cursor?: string | null) => invoke<Page<Project>>("project_list", { request: { query: query || null, cursor: cursor ?? null, projectId: null, limit: 200 } satisfies ProjectQuery }),
  captureProject: (toolIdList: ToolId[]) => invoke<Project["snapshot"]>("project_capture", { toolIdList }),
  project: (projectId: string) => invoke<Project>("project_get", { projectId }),
  exportProjects: () => invoke<ProjectExport>("project_snapshot_export"),
  importProjects: (request: { operationId: string; snapshot: ProjectExport; confirm: boolean }) => invoke<ProjectImportResult>("project_snapshot_import", { request }),
  saveProject: (request: ProjectSaveRequest) => invoke<Project>("project_save", { request }),
  applyProject: (request: ProjectApplyRequest) => invoke<ProjectApplyResult>("project_apply", { request }),
  rollbackProjectApply: (operationId: string) => invoke<ProjectApplyRollbackResult>("project_apply_rollback", { request: { operationId, confirm: true } }),
  pendingProjectApplies: () => invoke<ProjectPendingApplyView[]>("project_pending_applies"),
  previewProjectNative: (request: ProjectApplyRequest, preparationId?: string) => invoke<ProjectNativePreview>("project_native_preview", { request, preparationId }),
  applyProjectNative: (request: ProjectNativeApplyRequest, preparationId?: string) => invoke<ProjectApplyResult>("project_native_apply", { request, preparationId }),
  cancelProjectNativePreparation: (preparationId: string) => invoke<ProjectNativePreparationCancelResult>("project_native_cancel_preparation", { preparationId }),
  resumeProjectNative: (operationId: string) => invoke<ProjectApplyResult>("project_native_resume", { request: { operationId, confirm: true } }),
  pendingProjectNative: () => invoke<ProjectNativePendingView[]>("project_native_pending"),
  exportSnapshot: () => invoke<SnapshotExportArtifact>("export_snapshot"),
  importSnapshot: (request: SnapshotImportRequest) => invoke<SnapshotImportResult>("import_snapshot", { request }),
  previewPortableSnapshot: (operationId: string, byteArray: Uint8Array, archiveSha256: string) => invoke<PortablePreviewPage>("portable_snapshot_preview", byteArray, { headers: { "x-agent-dock-preview": "true", "x-agent-dock-operation": operationId, "x-agent-dock-sha256": archiveSha256 } }),
  portablePreviewPage: (query: PortablePreviewQuery) => invoke<PortablePreviewPage>("portable_snapshot_preview_page", { query }),
  forgetPortablePreview: (operationId: string) => invoke<void>("portable_snapshot_preview_forget", { operationId }),
  reviewPortableImport: (request: PortableImportPlanRequest, archive: Uint8Array) => invoke<PortableImportReview>("portable_snapshot_import_review", portableImportFrame(request, archive)),
  reviewSyncMerge: (request: SyncMergeReviewRequest, archive: Uint8Array) => invoke<SyncMergeReview>("sync_merge_review", portableImportFrame(request, archive)),
  executeSyncV2: (request: SyncExecutionRequest, archive: Uint8Array) => invoke<SyncExecutionView>("sync_execute_v2", portableImportFrame(request, archive)),
  resumeSyncExecution: (operationId: string, archive = new Uint8Array()) => invoke<SyncExecutionView>("sync_execution_resume", portableImportFrame({ operationId, confirm: true }, archive)),
  syncExecutionStatus: (operationId: string) => invoke<SyncExecutionView>("sync_execution_status", { operationId }),
  pendingSyncExecutions: () => invoke<SyncExecutionView[]>("sync_execution_pending"),
  abandonSyncExecution: (operationId: string) => invoke<SyncExecutionView>("sync_execution_abandon", { operationId, confirmed: true }),
  executePortableImport: (request: PortableImportExecuteRequest, archive: Uint8Array) => invoke<PortableImportExecutionView>("portable_snapshot_import_execute", portableImportFrame(request, archive)),
  resumePortableImport: (operationId: string, archive = new Uint8Array()) => invoke<PortableImportExecutionView>("portable_snapshot_import_resume", portableImportFrame({ operationId }, archive)),
  rollbackPortableImport: (operationId: string) => invoke<PortableImportExecutionView>("portable_snapshot_import_rollback", { operationId, confirmed: true }),
  portableImportStatus: (operationId: string) => invoke<PortableImportExecutionView>("portable_snapshot_import_status", { operationId }),
  pendingPortableImports: () => invoke<PortableImportExecutionView[]>("portable_snapshot_import_pending"),
  routingConfig: (toolId: ToolId) => invoke<RoutingConfig>("routing_get_config", { toolId }),
  routingCodexPreview: (request: RoutingNativePreviewRequest) => invoke<RoutingNativePreview>("routing_codex_preview", { request }),
  routingCodexPublish: (request: { selection: RoutingNativeSelection; cliRevision?: number | null; confirm: boolean }) => invoke<OperationAccepted>("routing_codex_publish", { request }),
  routingTokenStatus: (toolId: ToolId) => invoke<RouteTokenStatus>("routing_token_status", { toolId }),
  routingTokenPrepare: (request: RouteTokenWriteRequest) => invoke<RouteTokenWriteView>("routing_token_prepare", { request }),
  routingTokenRecover: (operationId: string) => invoke<OperationAccepted>("routing_token_recover", { request: { operationId, confirm: true } }),
  routingSwitchProvider: (request: { operationId: string; toolId: ToolId; expectedRevision: number; expectedFileHashes: Array<{ pathId: string; sha256?: string | null }>; intent: { kind: "set_provider"; providerId: string }; confirm: boolean }) => invoke<{ operationId: string; status: string }>("routing_switch_provider", { request }),
  routingQueue: (toolId: ToolId) => invoke<RoutingQueueView>("routing_get_queue", { toolId }),
  saveRoutingQueue: (request: RoutingQueueWriteRequest) => invoke<RoutingQueueView>("routing_save_queue", { request }),
  routingAggregation: (toolId: ToolId) => invoke<RoutingAggregationView>("routing_get_aggregation", { toolId }),
  saveRoutingAggregation: (request: RoutingAggregationWriteRequest) => invoke<RoutingAggregationView>("routing_save_aggregation", { request }),
  saveRoutingConfig: (request: { operationId: string; toolId: ToolId; expectedRevision: number; patch: RoutingConfigPatch; confirm: boolean }) => invoke<RoutingConfig>("routing_update_config", { request }),
  routingHealth: (toolId: ToolId) => invoke<ProviderHealth[]>("routing_get_health", { toolId }),
  routingLogs: (query?: Partial<UsageQuery>) => invoke<Page<RequestLog>>("routing_get_logs", { query: { limit: 200, ...query } }),
  routingModelAliases: (toolId: ToolId) => invoke<RoutingModelAlias[]>("routing_get_model_aliases", { toolId }),
  suggestRoutingModelAlias: (request: { toolId: ToolId; providerId: string; expectedProviderRevision: number; modelId: string }) => invoke<RoutingModelAliasSuggestion>("routing_suggest_model_alias", { request }),
  saveRoutingModelAlias: (request: { operationId: string; toolId: ToolId; alias: string; providerId: string; modelId: string; expectedRevision: number; confirm: boolean }) => invoke<RoutingModelAlias>("routing_save_model_alias", { request }),
  deleteRoutingModelAlias: (request: { operationId: string; toolId: ToolId; alias: string; expectedRevision: number; confirm: boolean }) => invoke<void>("routing_delete_model_alias", { request }),
  routingResetCircuit: (request: { operationId: string; toolId: ToolId; expectedRevision: number; action: "reset_circuit"; confirm: boolean }) => invoke<RuntimeStatusView>("routing_reset_circuit", { request }),
  routingStart: (request: { operationId: string; toolId: ToolId; expectedRevision: number; action: "start" | "stop"; confirm: boolean }) => invoke<RuntimeStatusView>("routing_start", { request }),
  routingStop: (request: { operationId: string; toolId: ToolId; expectedRevision: number; action: "start" | "stop"; confirm: boolean }) => invoke<RuntimeStatusView>("routing_stop", { request }),
  skills: (query?: string, cursor?: string | null) => invoke<Page<Skill>>("skill_search", { request: { query: query || null, cursor: cursor ?? null, limit: 200 } }),
  setSkillEnabled: (request: SkillBindingWriteRequest) => invoke<Skill>("skill_set_enabled", { request }),
  setSkillBindingsEnabled: (request: { operationId: string; skillId: string; bindingList: Array<{ toolId: ToolId; targetPath: string; expectedRevision: number }>; enabled: boolean; confirm: boolean }) => invoke<Skill>("skill_set_bindings_enabled", { request }),
  scanSkills: () => invoke<SkillScanResult>("skill_scan", { request: { operationId: crypto.randomUUID(), confirm: true } }),
  searchSkillsRemote: (query: string, page = 1, source: "github" | "skills_sh" = "github") => invoke<SkillRemoteSearchResult>("skill_search_remote", { request: { operationId: crypto.randomUUID(), source, query, page, perPage: 20 } }),
  installSkill: (request: SkillInstallRequest) => invoke<SkillInstallResult>("skill_install", { request }),
  skillGithubDirectories: (request: SkillGithubDirectoriesRequest) => invoke<SkillGithubDirectoriesView>("skill_github_directories", { request }),
  skillSourceResolve: (request: SkillSourceResolveRequest) => invoke<SkillSourceResolveView>("skill_source_resolve", { request }),
  skillGithubDirectoriesCancel: (operationId: string) => invoke<boolean>("skill_github_directories_cancel", { operationId }),
  skillRecoveries: (cursor?: string | null) => invoke<Page<SkillRecovery>>("skill_recovery_list", { request: { cursor: cursor ?? null, limit: 20 } }),
  recoverSkill: (request: SkillRecoveryRequest) => invoke<SkillRecoveryResult>("skill_recover", { request }),
  updateSkills: (request: { operationId: string; action: "check" | "apply"; targetList: Array<{ skillId: string; expectedRevision: number }>; confirm: boolean }) => invoke<SkillUpdateResult>("skill_update", { request }),
  syncSkill: (request: SkillSyncRequest) => invoke<SkillSyncResult>("skill_sync", { request }),
  skill: (skillId: string) => invoke<Skill>("skill_get", { skillId }),
  skillNativeSyncPreview: (selection: SkillNativeSyncSelection) => invoke<SkillNativeSyncPreview>("skill_native_sync_preview", { selection }),
  skillNativeSyncExecute: (request: { operationId: string; preview: SkillNativeSyncPreview; confirm: boolean }) => invoke<SkillSyncResult>("skill_native_sync_execute", { request }),
  skillNativeSyncRecover: (request: SkillNativeSyncRecovery) => invoke<SkillSyncResult>("skill_native_sync_recover", { request }),
  skillNativeSyncPending: () => invoke<SkillNativeSyncRecovery[]>("skill_native_sync_pending"),
  skillNativeSyncRecord: (operationId: string, skillId: string, toolId: ToolId, targetPath: string) => invoke<SkillNativeSyncRecovery>("skill_native_sync_record", { operationId, skillId, toolId, targetPath }),
  skillNativeSyncStatus: (operationId: string, selection: SkillNativeSyncSelection) => invoke<OperationStatusResponse>("skill_native_sync_status", { operationId, selection }),
  skillUpdateRecoveries: () => invoke<SkillUpdateRecovery[]>("skill_update_recovery_list"),
  skillUpdateStatus: (operationId: string) => invoke<SkillUpdateStatusView>("skill_update_status", { operationId }),
  skillUpdateList: (query: { cursor?: string | null; limit: number; pendingOnly: boolean }) => invoke<Page<{ task: SkillUpdateStatusView; createdAt: number; updatedAt: number }>>("skill_update_list", { query }),
  skillCleanupRecoveries: () => invoke<SkillCleanupRecovery[]>("skill_cleanup_list"),
  cleanupSkillBackups: (cleanupOperationId: string) => invoke<SkillCleanupResult>("skill_cleanup_backups", { request: { operationId: crypto.randomUUID(), cleanupOperationId, confirm: true } }),
  sessions: (query?: Partial<SessionQuery>) => invoke<Page<Session>>("session_search", { query: { cursor: null, limit: 200, ...query } satisfies SessionQuery }),
  sessionDirectories: (query?: Partial<SessionDirectoryQuery>) => invoke<Page<SessionDirectory>>("session_directories", { query: { cursor: null, limit: 50, ...query } satisfies SessionDirectoryQuery }),
  indexSession: (request: SessionIndexRequest) => invoke<SessionIndexResult>("session_index", { request }),
  sessionIndexStatus: (operationID: string) => invoke<SessionIndexTaskView>("session_index_status", { operationId: operationID }),
  sessionIndexLatest: (toolID: ToolId, relativePath: string) => invoke<SessionIndexTaskView | null>("session_index_latest", { toolId: toolID, relativePath }),
  sessionFiles: () => invoke<SessionFileView[]>("session_discover"),
  sessionDiscoveryReport: () => invoke<SessionDiscoveryReport>("session_discover_report"),
  session: (sessionId: string) => invoke<Session>("session_get", { sessionId }),
  sessionMessages: (query: SessionMessageQuery) => invoke<Page<Session["messageList"][number]>>("session_messages", { query }),
  sessionOutline: (query: SessionOutlineQuery) => invoke<Page<SessionOutlineEntry>>("session_outline", { query }),
  sessionMessageWindow: (sessionId: string, messageId: string) => invoke<SessionMessageWindow>("session_message_window", { request: { sessionId, messageId } }),
  sessionDelete: (request: SessionDeleteRequest) => invoke<{ operationId: string; status: string }>("session_delete", { request }),
  sessionDeleteStatus: (operationID: string) => invoke<SessionDeleteTaskView>("session_delete_status", { operationId: operationID }),
  sessionDeletePreview: (request: { sessionIdList: string[]; indexScope: SessionDeleteScope }) => invoke<SessionDeletePreview>("session_delete_preview", { request }),
  sessionExportMarkdown: (sessionId: string) => invoke<SessionExportArtifact>("session_export_markdown", { request: { sessionId } }),
  sessionExportMarkdownTask: (operationId: string, sessionId: string) => invoke<SessionExportTaskResult>("session_export_markdown_task", { request: { operationId, sessionId } }),
  sessionCopyMarkdown: (sessionId: string, turnAnchorMessageId?: string) => invoke<SessionExportArtifact>("session_copy_markdown", { request: { sessionId, turnAnchorMessageId: turnAnchorMessageId ?? null } }),
  sessionCopyEvent: (sessionId: string, messageId: string) => invoke<SessionExportArtifact>("session_copy_event", { request: { sessionId, messageId } }),
  sessionRestoreCommand: (sessionId: string) => invoke<SessionRestoreCommand>("session_restore_command", { sessionId }),
  usageSummary: (query?: Partial<UsageQuery>) => invoke<UsageSummary>("usage_summary", { query: { limit: 200, ...query } }),
  usageTrend: (query?: Partial<UsageQuery>) => invoke<UsageTrendPoint[]>("usage_trend", { query: { limit: 200, ...query } }),
  usageDetails: (query?: Partial<UsageQuery>) => invoke<Page<RequestLog>>("usage_details", { query: { limit: 200, ...query } }),
  usageRequestDetail: (attemptID: string) => invoke<UsageRequestDetailView>("usage_request_detail", { attemptId: attemptID }),
  pricing: (modelId: string, providerId?: string) => invoke<Pricing>("pricing_get", { query: { modelId, providerId: providerId ?? null } }),
  savePricing: (operationId: string, patch: PricingPatch) => invoke<Pricing>("pricing_update", { operationId, patch }),
  pricingUpdateStatus: (operationID: string) => invoke<PricingUpdateTaskView>("pricing_update_status", { operationId: operationID }),
  previewPriceImport: (operationId: string) => invoke<PriceImportPreview>("pricing_import_preview", { operationId }),
  priceImportPreviewStatus: (operationId: string) => invoke<PriceImportPreviewTaskView>("pricing_import_preview_status", { operationId }),
  priceImportStatus: (operationId: string) => invoke<PriceImportTaskView>("pricing_import_status", { operationId }),
  cancelPriceImport: (operationId: string) => invoke<boolean>("pricing_import_cancel", { operationId }),
  applyPriceImport: (request: PriceImportRequest) => invoke<PriceImportResult>("pricing_import_apply", { request }),
  pricingImportSource: (modelId: string) => invoke<PriceImportSource | null>("pricing_import_source", { query: { modelId } }),
  guardWindowClose: async (shouldBlock: () => boolean, onBlocked: () => void) => {
    if (!isTauri()) return () => {};
    return getCurrentWindow().onCloseRequested((event) => { if (shouldBlock()) { event.preventDefault(); onBlocked(); } });
  },
  prepareClose: () => invoke<RuntimeStatusView | null>("app_prepare_close"),
  closeWindow: () => getCurrentWindow().close(),
};
