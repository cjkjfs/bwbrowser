"use client";

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrent } from "@tauri-apps/plugin-deep-link";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useReducedMotion } from "motion/react";
import { useOnborda } from "onborda";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AboutDialog } from "@/components/about-dialog";
import { AccountPage } from "@/components/account-page";
import { AgentPage, type AgentTab } from "@/components/agent-page";
import { AiRewritePage } from "@/components/ai-rewrite-page";
import { AudioSilenceRemover } from "@/components/audio-silence-remover";
import { BwbrowserCloudAccountsDialog } from "@/components/bwbrowser-cloud-accounts";
import { BwbrowserEnvManagementDialog } from "@/components/bwbrowser-env-management";
import { BwbrowserLoginDialog } from "@/components/bwbrowser-login-dialog";
import { BwbrowserProxyManagementDialog } from "@/components/bwbrowser-proxy-management";
import { CloneProfileDialog } from "@/components/clone-profile-dialog";
import { CloseConfirmDialog } from "@/components/close-confirm-dialog";
import { CommandPalette } from "@/components/command-palette";
import { CommonToolsPage } from "@/components/common-tools-page";
import { CookieBotPage, type CookieBotTab } from "@/components/cookie-bot-page";
import { CookieCopyDialog } from "@/components/cookie-copy-dialog";
import { CookieManagementDialog } from "@/components/cookie-management-dialog";
import { CreateProfileDialog } from "@/components/create-profile-dialog";
import { DeleteConfirmationDialog } from "@/components/delete-confirmation-dialog";
import { DoubaoVideoPage } from "@/components/doubao-video-page";
import { ExtensionGroupAssignmentDialog } from "@/components/extension-group-assignment-dialog";
import { ExtensionManagementDialog } from "@/components/extension-management-dialog";
import { GroupAssignmentDialog } from "@/components/group-assignment-dialog";
import { GroupManagementDialog } from "@/components/group-management-dialog";
import HomeHeader from "@/components/home-header";
import { ImportProfileDialog } from "@/components/import-profile-dialog";
import { IntegrationsDialog } from "@/components/integrations-dialog";
import {
  LoginPromptDialog,
  markLoginPromptRead,
  shouldShowLoginPrompt,
} from "@/components/login-prompt-dialog";
import { ONBOARDING_TOUR } from "@/components/onboarding-provider";
import { PermissionDialog } from "@/components/permission-dialog";
import { PinnedAccountsStrip } from "@/components/pinned-accounts-strip";
import {
  type GateDecision,
  type GateFindings,
  PreLaunchGateDialog,
} from "@/components/pre-launch-gate-dialog";
import { ProfilesDataTable } from "@/components/profile-data-table";
import { ProfileGroupDragProvider } from "@/components/profile-group-drag";
import {
  type PasswordDialogMode,
  ProfilePasswordDialog,
} from "@/components/profile-password-dialog";
import { ProfileSelectorDialog } from "@/components/profile-selector-dialog";
import { ProfileSyncDialog } from "@/components/profile-sync-dialog";
import { ProxyAssignmentDialog } from "@/components/proxy-assignment-dialog";
import { ProxyDistributionDialog } from "@/components/proxy-distribution-dialog";
import { ProxyManagementDialog } from "@/components/proxy-management-dialog";
import { type AppPage, RailNav } from "@/components/rail-nav";
import { RemoteManagementPage } from "@/components/remote-management-page";
import { SettingsDialog } from "@/components/settings-dialog";
import { ShortcutsPage } from "@/components/shortcuts-page";
import { SyncAllDialog } from "@/components/sync-all-dialog";
import { SyncConfigDialog } from "@/components/sync-config-dialog";
import { SyncFollowerDialog } from "@/components/sync-follower-dialog";
import { SynchronizerPanel } from "@/components/synchronizer-panel";
import { ThankYouDialog } from "@/components/thank-you-dialog";
import { TipsDialog } from "@/components/tips-dialog";
import { TrashPage } from "@/components/trash-page";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { UserManagementPage } from "@/components/user-management-page";
import { VideoDownloadPage } from "@/components/video-download-page";
import { VideoToolsPage } from "@/components/video-tools-page";
import { WayfernConfigDialog } from "@/components/wayfern-config-dialog";
import { WayfernTermsDialog } from "@/components/wayfern-terms-dialog";
import { WelcomeDialog } from "@/components/welcome-dialog";
import { WindowResizeWarningDialog } from "@/components/window-resize-warning-dialog";
import { useAppUpdateNotifications } from "@/hooks/use-app-update-notifications";
import { useBwbrowserPermissions } from "@/hooks/use-bwbrowser-permissions";
import { useCloudAuth } from "@/hooks/use-cloud-auth";
import { useCommonTools } from "@/hooks/use-common-tools";
import { cookieBotScopeFor, useCookieBot } from "@/hooks/use-cookie-bot";
import { useGroupEvents } from "@/hooks/use-group-events";
import { useKonamiCode } from "@/hooks/use-konami-code";
import type { PermissionType } from "@/hooks/use-permissions";
import { usePermissions } from "@/hooks/use-permissions";
import { useProfileEvents } from "@/hooks/use-profile-events";
import { useProxyEvents } from "@/hooks/use-proxy-events";
import { useSyncSessions } from "@/hooks/use-sync-session";
import { useTips } from "@/hooks/use-tips";
import { useUpdateNotifications } from "@/hooks/use-update-notifications";
import { useVersionUpdater } from "@/hooks/use-version-updater";
import { useVpnEvents } from "@/hooks/use-vpn-events";
import { useWayfernTerms } from "@/hooks/use-wayfern-terms";
import { parseBackendError, translateBackendError } from "@/lib/backend-errors";
import { fireSprinkleConfetti } from "@/lib/confetti";
import {
  canUseCookieBot,
  canUseRemoteControl,
  getEntitlements,
} from "@/lib/entitlements";
import {
  ONBOARDING_TOUR_CLOSED_EVENT,
  ONBOARDING_TOUR_FINISHED_EVENT,
  setOnboardingActive,
} from "@/lib/onboarding-signal";
import {
  matchesProfile,
  type ProfileSearchContext,
  parseProfileSearch,
} from "@/lib/profile-search";
import {
  matchesGroupDigit,
  matchesShortcut,
  SHORTCUTS,
  type ShortcutId,
} from "@/lib/shortcuts";
import type { TipAction } from "@/lib/tips";
import {
  dismissToast,
  showErrorToast,
  showSuccessToast,
  showSyncProgressToast,
  showToast,
} from "@/lib/toast-utils";
import { cn } from "@/lib/utils";
import type {
  BrowserProfile,
  ConsistencyResult,
  ExtensionGroup,
  PreLaunchChecks,
  SyncSettings,
  WayfernConfig,
} from "@/types";

type GateRequest = {
  profile: BrowserProfile;
  findings: GateFindings;
};

type LaunchResult = {
  status: "launched" | "cancelled" | "blocked";
};

/**
 * Rebuild the mismatch detail the gate dialog renders from a
 * FINGERPRINT_EXIT_MISMATCH error's params. Every param is a string, because
 * backend error params always are.
 */
function consistencyFromErrorParams(
  params?: Record<string, string>,
): ConsistencyResult {
  return {
    consistent: false,
    checked: true,
    exit_ip: params?.exitIp || null,
    exit_country_code: params?.exitCountry || null,
    exit_timezone: params?.exitTimezone || null,
    fingerprint_timezone: params?.fingerprintTimezone || null,
    fingerprint_language: params?.fingerprintLanguage || null,
    mismatches: (params?.mismatches ?? "").split(",").filter(Boolean),
    // Carried through rather than defaulted to empty: a dimension nothing
    // compared must not be rebuilt here as a dimension that passed.
    unverified: (params?.unverified ?? "").split(",").filter(Boolean),
  };
}

type BrowserTypeString = "wayfern" | "chromium";

interface PendingUrl {
  id: string;
  url: string;
}

export default function Home() {
  const { t } = useTranslation();
  const reducedMotion = useReducedMotion();
  // Mount global version update listener/toasts
  useVersionUpdater();

  // Use the new profile events hook for centralized profile management
  const {
    profiles,
    runningProfiles,
    isLoading: profilesLoading,
    error: profilesError,
    loadProfiles,
  } = useProfileEvents();

  // First-run onboarding tour (Onborda).
  const { startOnborda, setCurrentStep, isOnbordaVisible, currentStep } =
    useOnborda();
  const onboardingHandledRef = useRef(false);
  const [welcomeOpen, setWelcomeOpen] = useState(false);
  const [thankYouOpen, setThankYouOpen] = useState(false);
  // null = onboarding decision pending; false = not a first-run session (run
  // normal permission checks); true = first-run session, so "Not now" really
  // defers the standalone permission dialog until a later launch.
  const [firstRunOnboarding, setFirstRunOnboarding] = useState<boolean | null>(
    null,
  );

  const persistOnboardingComplete = useCallback(() => {
    void invoke("complete_onboarding").catch((err: unknown) => {
      console.error("Failed to persist onboarding completion:", err);
    });
  }, []);

  // Welcome flow finished. Existing-profile users are done after the welcome +
  // commercial-use steps; users with no profile yet continue into the in-app
  // product tour that walks them through creating their first profile.
  const handleWelcomeComplete = useCallback(() => {
    setWelcomeOpen(false);
    if (profiles.length === 0) {
      startOnborda(ONBOARDING_TOUR);
    } else {
      persistOnboardingComplete();
    }
  }, [persistOnboardingComplete, profiles.length, startOnborda]);

  // Finishing or explicitly skipping the product tour completes the one-shot
  // onboarding. Only reaching the end triggers the celebration.
  useEffect(() => {
    const handleClosed = () => persistOnboardingComplete();
    const handleFinished = () => setThankYouOpen(true);
    window.addEventListener(ONBOARDING_TOUR_CLOSED_EVENT, handleClosed);
    window.addEventListener(ONBOARDING_TOUR_FINISHED_EVENT, handleFinished);
    return () => {
      window.removeEventListener(ONBOARDING_TOUR_CLOSED_EVENT, handleClosed);
      window.removeEventListener(
        ONBOARDING_TOUR_FINISHED_EVENT,
        handleFinished,
      );
    };
  }, [persistOnboardingComplete]);

  // Suppress the global browser-download toasts while onboarding (welcome or
  // tour) is active — the welcome dialog shows setup progress itself.
  useEffect(() => {
    setOnboardingActive(welcomeOpen || isOnbordaVisible);
  }, [welcomeOpen, isOnbordaVisible]);

  // While the tour is visible, keep the body pinned to the left. Onborda calls
  // scrollIntoView({ inline: "center" }) on the highlighted element; because the
  // body is overflow-hidden it can still be scrolled programmatically, which
  // would shove the whole app (rail and all) sideways with no way to scroll
  // back. The profile table keeps its own scroll container, untouched here.
  useEffect(() => {
    if (!isOnbordaVisible) return;
    const pin = () => {
      if (document.body.scrollLeft !== 0) document.body.scrollLeft = 0;
      if (document.documentElement.scrollLeft !== 0)
        document.documentElement.scrollLeft = 0;
    };
    pin();
    window.addEventListener("scroll", pin, true);
    return () => window.removeEventListener("scroll", pin, true);
  }, [isOnbordaVisible]);

  // On the very first launch, always show the welcome + commercial-use steps.
  // The completion flag is only persisted after the user finishes or skips the
  // full flow, so an interrupted setup can recover on the next launch.
  // The welcome dialog itself decides whether to continue into the browser
  // download + profile-creation flow — only when the user has no profile yet.
  useEffect(() => {
    if (profilesLoading || onboardingHandledRef.current) return;
    onboardingHandledRef.current = true;
    void (async () => {
      try {
        const completed = await invoke<boolean>("get_onboarding_completed");
        if (completed) {
          setFirstRunOnboarding(false);
          return;
        }
        setFirstRunOnboarding(true);
        setWelcomeOpen(true);
      } catch (err) {
        console.error("Onboarding init failed:", err);
        setFirstRunOnboarding(false);
      }
    })();
  }, [profilesLoading]);

  // Advance from the "create a profile" step to the "DNS blocking" step as soon
  // as the user's first profile exists (its DNS dropdown is now in the DOM).
  useEffect(() => {
    if (isOnbordaVisible && currentStep === 0 && profiles.length > 0) {
      // Small delay so the new profile row (and its DNS dropdown target) has
      // mounted before Onborda re-points at it. Owning the timeout here lets
      // cleanup cancel it if the tour closes, instead of reopening a dismissed
      // tour when Onborda's delayed setter eventually fires.
      const timeout = window.setTimeout(() => setCurrentStep(1), 300);
      return () => window.clearTimeout(timeout);
    }
  }, [isOnbordaVisible, currentStep, profiles.length, setCurrentStep]);

  const {
    groups: groupsData,
    isLoading: groupsLoading,
    error: groupsError,
    loadGroups,
  } = useGroupEvents();

  const {
    storedProxies,
    isLoading: proxiesLoading,
    error: proxiesError,
  } = useProxyEvents();

  const { vpnConfigs } = useVpnEvents();

  // Extension groups feed both the table's Ext column and the search filter's
  // `ext:` lookup, so the list is loaded here and handed down rather than
  // fetched twice. Refreshed when the backend emits 'extensions-changed'
  // (group rename/create/delete).
  const [extensionGroups, setExtensionGroups] = useState<ExtensionGroup[]>([]);

  useEffect(() => {
    let mounted = true;
    let unlisten: (() => void) | undefined;
    const load = async () => {
      try {
        const data = await invoke<ExtensionGroup[]>("list_extension_groups");
        if (mounted) setExtensionGroups(data);
      } catch (e) {
        console.error("Failed to load extension groups:", e);
      }
    };
    void load();
    void listen("extensions-changed", () => {
      void load();
    }).then((u) => {
      if (mounted) unlisten = u;
      else u();
    });
    return () => {
      mounted = false;
      unlisten?.();
    };
  }, []);

  // Synchronizer sessions
  const {
    sessions: syncSessions,
    getProfileSyncInfo,
    applySession,
  } = useSyncSessions();
  const [syncLeaderProfile, setSyncLeaderProfile] =
    useState<BrowserProfile | null>(null);

  // Wayfern terms and commercial trial hooks
  const {
    termsAccepted,
    isLoading: termsLoading,
    checkTerms,
  } = useWayfernTerms();
  // Cloud auth for cross-OS unlock
  const {
    user: cloudUser,
    loggedInAt: cloudLoggedInAt,
    isBwbrowserLogin,
  } = useCloudAuth();
  const crossOsUnlocked = getEntitlements(cloudUser).crossOsFingerprints;
  useBwbrowserPermissions();

  // 工具库：清单按公司隔离拉取；软件清单为空则标题栏不显示 TAB。
  // 全页内嵌视图（同爆文库），与爆文库/购买会员互斥。
  const [commonToolsActive, setCommonToolsActive] = useState(false);
  const commonToolsCompanyId = cloudUser?.teamId
    ? Number.parseInt(cloudUser.teamId, 10)
    : null;
  const { tools: commonToolsList, loaded: commonToolsLoaded } =
    useCommonTools(commonToolsCompanyId);
  // 工具库 TAB 切换（与 toggleBaowenkuTab 同规格）：进工具库时 park 弹窗、
  // 退出爆文库与购买面板；退出工具库时 unpark 回工作台。
  // park 幂等（classList.add），爆文库↔工具库互切时弹窗保持隐藏不闪现。
  const toggleToolsTab = useCallback((active: boolean) => {
    setTabAnimated(true);
    const portals = document.body.querySelectorAll<HTMLElement>(
      "[data-slot='dialog-overlay'], [data-slot='dialog-content']",
    );
    if (active) {
      portals.forEach((el) => el.classList.add("bw-dialog-parked"));
      setBaowenkuTabActive(false);
      localStorage.setItem("baowenku_tab_active", "0");
      setPurchaseOpen(false);
      setPurchaseUrl(null);
    } else {
      portals.forEach((el) => el.classList.remove("bw-dialog-parked"));
    }
    setCommonToolsActive(active);
  }, []);

  // 应用启动时，自动弹出 Bwbrowser 登录对话框
  // 即使已登录也弹：记住密码时显示倒计时自动登录，用户可取消后切换账号
  const [hasShownLoginDialog, setHasShownLoginDialog] = useState(false);
  useEffect(() => {
    if (hasShownLoginDialog) return;
    // 等首屏初始化完成后再弹
    if (profilesLoading || termsLoading) return;
    if (firstRunOnboarding === true) return;
    if (welcomeOpen) return;
    setBwbrowserLoginDialogOpen(true);
    setHasShownLoginDialog(true);
  }, [
    hasShownLoginDialog,
    profilesLoading,
    termsLoading,
    firstRunOnboarding,
    welcomeOpen,
  ]);
  // Feature tips and the paid-plan welcome wait for a settled app: not the
  // first-run session, terms accepted, nothing modal in the way.
  const tipsFlow = useTips({
    cloudUser,
    loggedInAt: cloudLoggedInAt,
    ready:
      firstRunOnboarding === false &&
      !profilesLoading &&
      !welcomeOpen &&
      !thankYouOpen &&
      !isOnbordaVisible &&
      !termsLoading &&
      termsAccepted === true,
  });
  const { openTips, closeTips } = tipsFlow;
  // Bulk run/stop is a paid (browser automation) feature, matching the
  // /v1/profiles/batch/run API gate. Free/solo users see the bulk Run/Stop
  // actions disabled with a Pro badge.
  const automationUnlocked = getEntitlements(cloudUser).browserAutomation;
  // The rail needs to show a live run from every page, so the shell subscribes
  // to the shared cookie-bot store too. It is a module singleton, so this costs
  // one more listener and no extra request. This is also what starts the event
  // stream for a user who signs in without restarting the app.
  const { liveSessions: cookieBotLiveSessions } = useCookieBot(
    canUseCookieBot(cloudUser),
    cookieBotScopeFor(cloudUser),
  );

  const [selfHostedSyncConfigured, setSelfHostedSyncConfigured] =
    useState(false);

  const checkSelfHostedSync = useCallback(async () => {
    try {
      const settings = await invoke<SyncSettings>("get_sync_settings");
      const hasConfig = Boolean(
        settings.sync_server_url && settings.sync_token,
      );
      setSelfHostedSyncConfigured(hasConfig && !cloudUser);
    } catch {
      setSelfHostedSyncConfigured(false);
    }
  }, [cloudUser]);

  // Cloud sync follows `cloudBackup`, NOT `crossOsFingerprints`. They agreed on
  // every plan until Solo, which buys 20 cloud backups and deliberately has no
  // fingerprint editing — so deriving sync from the fingerprint capability put a
  // Pro badge on the one feature a Solo customer is paying for.
  const cloudBackupUnlocked = getEntitlements(cloudUser).cloudBackup;
  const syncUnlocked = cloudBackupUnlocked || selfHostedSyncConfigured;

  const [currentPage, setCurrentPage] = useState<AppPage>("cloudAccounts");
  const [accountDialogOpen, setAccountDialogOpen] = useState(false);
  // Tracks which tab inside the shared proxy-management page should be active.
  // The VPN rail item routes to the same page but pre-selects the VPN tab.
  const [proxyManagementInitialTab, setProxyManagementInitialTab] = useState<
    "proxies" | "vpns"
  >("proxies");
  const [integrationsInitialTab, setIntegrationsInitialTab] = useState<
    "api" | "mcp" | "remote"
  >("api");
  const [cookieBotDialogOpen, setCookieBotDialogOpen] = useState(false);
  const [cookieBotInitialTab, setCookieBotInitialTab] =
    useState<CookieBotTab>("overview");
  const [agentDialogOpen, setAgentDialogOpen] = useState(false);
  const [agentInitialTab, setAgentInitialTab] = useState<AgentTab>("run");
  const [createProfileDialogOpen, setCreateProfileDialogOpen] = useState(false);
  const [settingsDialogOpen, setSettingsDialogOpen] = useState(false);
  // A settings section to land on, set by a tip's action for one opening.
  const [settingsInitialSection, setSettingsInitialSection] = useState<
    string | null
  >(null);
  const [trashPageOpen, setTrashPageOpen] = useState(false);
  const [integrationsDialogOpen, setIntegrationsDialogOpen] = useState(false);
  const [importProfileDialogOpen, setImportProfileDialogOpen] = useState(false);
  const [proxyManagementDialogOpen, setProxyManagementDialogOpen] =
    useState(false);
  const [bwbrowserProxyDialogOpen, setBwbrowserProxyDialogOpen] =
    useState(false);
  const [bwbrowserEnvDialogOpen, setBwbrowserEnvDialogOpen] = useState(false);
  const [
    bwbrowserCloudAccountsDialogOpen,
    setBwbrowserCloudAccountsDialogOpen,
  ] = useState(false);
  const [wayfernConfigDialogOpen, setWayfernConfigDialogOpen] = useState(false);
  const [groupManagementDialogOpen, setGroupManagementDialogOpen] =
    useState(false);
  const [extensionManagementDialogOpen, setExtensionManagementDialogOpen] =
    useState(false);
  const [groupAssignmentDialogOpen, setGroupAssignmentDialogOpen] =
    useState(false);
  const [
    extensionGroupAssignmentDialogOpen,
    setExtensionGroupAssignmentDialogOpen,
  ] = useState(false);
  const [
    selectedProfilesForExtensionGroup,
    setSelectedProfilesForExtensionGroup,
  ] = useState<string[]>([]);
  const [proxyAssignmentDialogOpen, setProxyAssignmentDialogOpen] =
    useState(false);
  const [cookieCopyDialogOpen, setCookieCopyDialogOpen] = useState(false);
  const [cookieManagementDialogOpen, setCookieManagementDialogOpen] =
    useState(false);
  const [
    currentProfileForCookieManagement,
    setCurrentProfileForCookieManagement,
  ] = useState<BrowserProfile | null>(null);
  const [selectedProfilesForCookies, setSelectedProfilesForCookies] = useState<
    string[]
  >([]);
  const [selectedGroupId, setSelectedGroupId] = useState<string>("__all__");
  const [selectedProfilesForGroup, setSelectedProfilesForGroup] = useState<
    string[]
  >([]);
  const [selectedProfilesForProxy, setSelectedProfilesForProxy] = useState<
    string[]
  >([]);
  const [proxyDistributionDialogOpen, setProxyDistributionDialogOpen] =
    useState(false);
  const [selectedProfilesForDistribution, setSelectedProfilesForDistribution] =
    useState<string[]>([]);
  const [selectedProfiles, setSelectedProfiles] = useState<string[]>([]);
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [pendingUrls, setPendingUrls] = useState<PendingUrl[]>([]);
  const [currentProfileForWayfernConfig, setCurrentProfileForWayfernConfig] =
    useState<BrowserProfile | null>(null);
  const [cloneProfile, setCloneProfile] = useState<BrowserProfile | null>(null);
  const [passwordDialogProfile, setPasswordDialogProfile] =
    useState<BrowserProfile | null>(null);
  const [passwordDialogMode, setPasswordDialogMode] =
    useState<PasswordDialogMode>("set");
  const pendingLaunchAfterUnlockRef = useRef<BrowserProfile | null>(null);
  const [windowResizeWarningOpen, setWindowResizeWarningOpen] = useState(false);
  const windowResizeWarningResolver = useRef<
    ((proceed: boolean) => void) | null
  >(null);
  const [permissionDialogOpen, setPermissionDialogOpen] = useState(false);
  const [currentPermissionType, setCurrentPermissionType] =
    useState<PermissionType>("microphone");
  const [showBulkDeleteConfirmation, setShowBulkDeleteConfirmation] =
    useState(false);
  const [isBulkDeleting, setIsBulkDeleting] = useState(false);
  const [syncConfigDialogOpen, setSyncConfigDialogOpen] = useState(false);
  const [bwbrowserLoginDialogOpen, setBwbrowserLoginDialogOpen] =
    useState(false);
  const [syncAllDialogOpen, setSyncAllDialogOpen] = useState(false);
  const [profileSyncDialogOpen, setProfileSyncDialogOpen] = useState(false);
  const [currentProfileForSync, setCurrentProfileForSync] =
    useState<BrowserProfile | null>(null);
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [aboutDialogOpen, setAboutDialogOpen] = useState(false);
  // Pre-launch gate. Requests queue instead of overwriting a single resolver:
  // a bulk run enqueues one per profile, and every waiter must settle or the
  // Promise.allSettled below it never resolves and the bulk spinner sticks.
  const gateQueueRef = useRef<
    Array<{
      id: number;
      req: GateRequest;
      /// The bulk run this request belongs to, or undefined for a single
      /// launch. Carried per entry so a blanket "apply to the rest" can only
      /// ever claim the run its own dialog came from.
      runId: number | undefined;
      resolve: (decision: GateDecision) => void;
    }>
  >([]);
  const gateRequestSeqRef = useRef(0);
  const [gateState, setGateState] = useState<{
    id: number;
    req: GateRequest;
    remaining: number;
  } | null>(null);
  // Set when the user ticks "apply to the remaining profiles" during a bulk
  // run, so the rest are answered without prompting again. Scoped to one bulk
  // run and to the severity it was given for.
  const blanketGateDecisionRef = useRef<{
    decision: GateDecision;
    /// Only auto-answers gates no more severe than the one the user saw. A
    /// choice made on an extension warning must never silently bypass a hard
    /// block on a later profile.
    coversBlocking: boolean;
    /// Identifies the bulk run, so a single launch started while a bulk run is
    /// in flight still gets its own dialog.
    runId: number;
  } | null>(null);
  const bulkRunIdRef = useRef(0);
  // Owned by page.tsx so the command palette can request opening the profile
  // info dialog. ProfilesDataTable consumes it through controlled props.
  const [profileInfoDialog, setProfileInfoDialog] =
    useState<BrowserProfile | null>(null);
  const [profileInfoOpenMethod, setProfileInfoOpenMethod] = useState<
    "pointer" | "keyboard"
  >("pointer");
  const { isMicrophoneAccessGranted, isCameraAccessGranted, isInitialized } =
    usePermissions();

  const handleSelectGroup = useCallback((groupId: string) => {
    setSelectedGroupId(groupId);
    setSelectedProfiles([]);
  }, []);

  const [importChromePickOpen, setImportChromePickOpen] = useState(false);

  const doImportChrome = useCallback(async (profileId: string) => {
    try {
      const res = await invoke<{
        cookies_imported?: number;
        errors?: string[];
      }>("import_chrome_login_cookies", { profileId });
      showSuccessToast(
        `登录数据已导入 ${res?.cookies_imported ?? 0} 条并同步到云端`,
        {
          description:
            res?.errors?.length && res.errors[0] ? res.errors[0] : undefined,
        },
      );
    } catch (err) {
      showErrorToast(
        `导入登录数据失败: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }, []);

  // ===== 爆文库全页 TAB（2026-11-21） =====
  // 标题栏 TAB 切换：工作台 / 爆文库。点爆文库整个内容区变成网页；
  // iframe 挂载后不卸载（切走仅 CSS 隐藏），网页会话/滚动位置持久。
  // URL 由后端命令 bwbrowser_get_baowenku_url 构造（自动登录，每次拉取刷新登录态）。
  const [baowenkuTabActive, setBaowenkuTabActive] = useState(
    () => localStorage.getItem("baowenku_tab_active") === "1",
  );
  // 远程管理画面墙全屏（2026-12-03）：全屏时隐藏左侧导航栏，
  // 状态由 remote-wall-page 通过全局事件 bw-wall-fullscreen 广播
  const [wallFullscreen, setWallFullscreen] = useState(false);
  useEffect(() => {
    const onWallFullscreen = (e: Event) =>
      setWallFullscreen(Boolean((e as CustomEvent).detail));
    window.addEventListener("bw-wall-fullscreen", onWallFullscreen);
    return () =>
      window.removeEventListener("bw-wall-fullscreen", onWallFullscreen);
  }, []);
  // 工作台/爆文库滑入动画开关（2026-12-02）：首次点 TAB 切换后才启用，
  // 启动时不播动画
  const [tabAnimated, setTabAnimated] = useState(false);
  const [baowenkuUrl, setBaowenkuUrl] = useState<string | null>(null);
  const [baowenkuLoading, setBaowenkuLoading] = useState(false);
  // 登录态监测辅助（2026-11-23）：URL 设置时间（宽限期判断）、自动重登计数、
  // 上次重登时间、放弃提示标记（均为 ref，避免 state 重渲染干扰监测循环）。
  const baowenkuUrlSetAtRef = useRef(0);
  const baowenkuReloginCountRef = useRef(0);
  const baowenkuLastReloginRef = useRef(0);
  const baowenkuGiveUpToastRef = useRef(false);
  const fetchBaowenkuUrl = useCallback(() => {
    setBaowenkuLoading(true);
    invoke<string>("bwbrowser_get_baowenku_url")
      .then((url) => {
        // 追加时间戳参数：每次拉取的 URL 都不同 → iframe key 变化强制重载
        //（auto_login 处理会忽略未知参数）。重登/手动刷新共用此机制。
        const sep = url.includes("?") ? "&" : "?";
        baowenkuUrlSetAtRef.current = Date.now();
        setBaowenkuUrl(`${url}${sep}_=${Date.now()}`);
      })
      .catch((err: unknown) => {
        const msg = err instanceof Error ? err.message : String(err);
        showErrorToast(`打开爆文库失败: ${msg}`);
      })
      .finally(() => {
        setBaowenkuLoading(false);
      });
  }, []);
  // 绑定状态监听已移除（2026-12-02）：工作台/爆文库 TAB 常显、进网站后台
  // 不再有绑定门槛，无需跟踪 vps_bind 状态。
  // TAB 激活但还没拉过 URL（首次点开 / 启动时恢复了上次的 TAB）→ 拉取
  useEffect(() => {
    if (baowenkuTabActive && !baowenkuUrl && !baowenkuLoading) {
      fetchBaowenkuUrl();
    }
  }, [baowenkuTabActive, baowenkuUrl, baowenkuLoading, fetchBaowenkuUrl]);
  const toggleBaowenkuTab = useCallback((active: boolean) => {
    // 首次切换后启用滑入动画（2026-12-02）：避免应用启动时主内容区
    // 播放一次无意义的入场动画。
    setTabAnimated(true);
    // 切回工作台：清空自动重登计数，下次进爆文库重新计
    if (!active) {
      baowenkuReloginCountRef.current = 0;
      baowenkuGiveUpToastRef.current = false;
      // 点「工作台」TAB 同时关闭购买会员面板（2026-12-02）：购买页打开时
      // 工作台 TAB 不选中，点击即视为回到工作台。
      setPurchaseOpen(false);
      setPurchaseUrl(null);
    }
    // 进爆文库时关闭购买会员面板（2026-12-02）：两个全页视图互斥，
    // 爆文库 TAB 点击必须覆盖掉已打开的购买页。
    // 2026-12-13：同时退出工具库全页视图（三 TAB 互斥）。
    if (active) {
      setPurchaseOpen(false);
      setPurchaseUrl(null);
      setCommonToolsActive(false);
    }
    // 后台暂存/恢复打开中的弹窗（2026-11-28）：nonModal 弹窗点 TAB 会被
    // Radix outside-click 关掉，用户要求切爆文库回来弹窗还在。做法：切走时
    // 给 Radix portal（body 直挂的 dialog overlay/content）整体加
    // .bw-dialog-parked（display:none，组件状态不打断），切回时移除。
    const portals = document.body.querySelectorAll<HTMLElement>(
      "[data-slot='dialog-overlay'], [data-slot='dialog-content']",
    );
    if (active) {
      portals.forEach((el) => el.classList.add("bw-dialog-parked"));
    } else {
      portals.forEach((el) => el.classList.remove("bw-dialog-parked"));
    }
    // 点击已激活的「爆文库」TAB 不再强制刷新（2026-11-23 用户反馈：点击就
    // 刷新打断浏览）。掉登录重新登录完全由登录态监测自动处理——后台页面
    // 每 5 秒上报登录态，未登录时自动重拉 auto_login URL 重载 iframe。
    setBaowenkuTabActive(active);
    localStorage.setItem("baowenku_tab_active", active ? "1" : "0");
  }, []);

  // ===== 购买会员面板（2026-12-02） =====
  // 标题栏右上角「购买会员」按钮 → window-drag-area 派发 bw-open-purchase
  // 事件（携带 PHP 服务器套餐充值页 auto_login URL）→ 这里打开内嵌 iframe
  // 面板。与爆文库 TAB 互斥：打开购买面板自动切走爆文库，关闭自动切回。
  const [purchaseUrl, setPurchaseUrl] = useState<string | null>(null);
  const [purchaseOpen, setPurchaseOpen] = useState(false);
  useEffect(() => {
    const onOpen = (event: Event) => {
      const detail = (event as CustomEvent<{ url?: string }>).detail;
      if (!detail?.url) return;
      setPurchaseUrl(detail.url);
      setPurchaseOpen(true);
      setBaowenkuTabActive(false);
      setCommonToolsActive(false);
      localStorage.setItem("baowenku_tab_active", "0");
    };
    const onError = (event: Event) => {
      const detail = (event as CustomEvent<{ message?: string }>).detail;
      showErrorToast(`打开购买会员失败: ${detail?.message ?? "未知错误"}`);
    };
    window.addEventListener("bw-open-purchase", onOpen);
    window.addEventListener("bw-purchase-error", onError);
    return () => {
      window.removeEventListener("bw-open-purchase", onOpen);
      window.removeEventListener("bw-purchase-error", onError);
    };
  }, []);
  const closePurchase = useCallback(() => {
    setPurchaseOpen(false);
    setPurchaseUrl(null);
  }, []);

  // ===== 爆文库内嵌页弹窗桥（2026-11-22，2026-11-24 整体改造） =====
  // 爆文库 iframe 里的 window.open / target=_blank 请求会被 Tauri webview
  // 吞掉（无新窗口处理函数），页面端改为 postMessage 桥；这里接收后用
  // 外部浏览器打开，浏览器 exe 与用户数据目录由云端 users.php 权限组配置
  // 下发（get_permissions 同步，空=客户端默认探测 Chrome→Edge / 浏览器默认
  // profile）。localStorage 键 bw_ext_browser_exe / bw_ext_browser_dir 可
  // 本机覆盖；Rust 侧 spawn 失败回退系统默认浏览器 openUrl。
  const openBaowenkuLinkWindow = useCallback(async (rawUrl: string) => {
    const url = rawUrl.trim();
    if (!/^https?:\/\//i.test(url)) return;
    const exe = localStorage.getItem("bw_ext_browser_exe") || null;
    const dir = localStorage.getItem("bw_ext_browser_dir") || null;
    try {
      await invoke("open_external_link", { url, exe, dir });
    } catch {
      void openUrl(url);
    }
  }, []);

  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      try {
        const data = event.data as
          | { source?: string; type?: string; url?: unknown }
          | undefined;
        if (
          data?.source !== "baowenku-page" ||
          data.type !== "open-url" ||
          typeof data.url !== "string"
        ) {
          return;
        }
        // 仅接受 baowenku.com 系来源的消息
        const hostname = new URL(event.origin).hostname;
        if (hostname !== "baowenku.com" && !hostname.endsWith(".baowenku.com"))
          return;
        void openBaowenkuLinkWindow(data.url);
      } catch {
        // 忽略畸形消息
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [openBaowenkuLinkWindow]);

  // ===== 爆文库登录态监测 + 自动重登（2026-11-23，用户要求） =====
  // 爆文库 TAB 激活期间，内嵌的 yacm 后台页面（nav.php）在 iframe 内每 5 秒
  // postMessage 上报 PHP 会话登录态；收到「未登录」即自动重新拉取 auto_login
  // URL（内含凭据）重载 iframe 完成自动登录。防护逻辑：
  //   - 宽限期：URL 刚设置 12 秒内的未登录报告忽略（auto_login 跳转链进行中）；
  //   - 限流：距上次自动重登 < 8 秒忽略；
  //   - 上限：连续 3 次自动重登仍未登录 → 停止（凭据可能失效），toast 提示；
  //     登录成功（logged_in=true）或切回工作台时计数清零。
  useEffect(() => {
    if (!baowenkuTabActive) return;
    const onMessage = (event: MessageEvent) => {
      try {
        const data = event.data as
          | { source?: string; type?: string; logged_in?: unknown }
          | undefined;
        if (data?.source !== "baowenku-page" || data.type !== "login-state") {
          return;
        }
        // 仅接受 baowenku.com 系来源的消息
        const hostname = new URL(event.origin).hostname;
        if (hostname !== "baowenku.com" && !hostname.endsWith(".baowenku.com"))
          return;
        if (data.logged_in === true) {
          baowenkuReloginCountRef.current = 0;
          baowenkuGiveUpToastRef.current = false;
          return;
        }
        // 未登录报告：依次过宽限期、限流、重试上限，再触发自动重登
        const now = Date.now();
        if (now - baowenkuUrlSetAtRef.current < 12000) return;
        if (now - baowenkuLastReloginRef.current < 8000) return;
        if (baowenkuReloginCountRef.current >= 3) {
          if (!baowenkuGiveUpToastRef.current) {
            baowenkuGiveUpToastRef.current = true;
            showErrorToast(
              "爆文库自动登录未成功（已重试3次），请检查云端账号密码或稍后再试",
            );
          }
          return;
        }
        baowenkuReloginCountRef.current += 1;
        baowenkuLastReloginRef.current = now;
        fetchBaowenkuUrl();
      } catch {
        // 忽略畸形消息
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [baowenkuTabActive, fetchBaowenkuUrl]);

  const handleRailNavigate = useCallback(
    (page: AppPage) => {
      // 切换导航页时回到工作台视图（爆文库 TAB 自动收起）
      setBaowenkuTabActive(false);
      localStorage.setItem("baowenku_tab_active", "0");
      // Always reset every sub-page-able dialog before opening the next one,
      // so navigating from one rail item to another doesn't stack two
      // sub-pages on top of each other.
      setSettingsDialogOpen(false);
      setProxyManagementDialogOpen(false);
      setExtensionManagementDialogOpen(false);
      setGroupManagementDialogOpen(false);
      setIntegrationsDialogOpen(false);
      setImportProfileDialogOpen(false);
      setAccountDialogOpen(false);
      setCookieBotDialogOpen(false);
      setAgentDialogOpen(false);
      setTrashPageOpen(false);
      setSettingsInitialSection(null);

      setCurrentPage(page);
      switch (page) {
        case "profiles":
          // Bwbrowser 登录时直接显示云端环境管理（嵌入式页面，不需要弹对话框）
          break;
        case "settings":
          setSettingsDialogOpen(true);
          break;
        case "proxies":
          // Bwbrowser 登录时直接显示嵌入式代理中心页面
          if (!isBwbrowserLogin) {
            setProxyManagementInitialTab("proxies");
            setProxyManagementDialogOpen(true);
          }
          break;
        case "cloudAccounts":
          // 直接显示嵌入式云端账号页面
          break;
        case "extensions":
          setExtensionManagementDialogOpen(true);
          break;
        case "groups":
          setGroupManagementDialogOpen(true);
          break;
        case "cookieBot":
          setCookieBotDialogOpen(true);
          break;
        case "agent":
          setAgentDialogOpen(true);
          break;
        case "integrations":
          setIntegrationsDialogOpen(true);
          break;
        case "import":
          setImportProfileDialogOpen(true);
          break;
        case "vpns":
          // VPNs share the proxy management page; pre-select the VPN tab so
          // the user lands directly on the right list.
          if (isBwbrowserLogin) {
            setBwbrowserProxyDialogOpen(true);
          } else {
            setProxyManagementInitialTab("vpns");
            setProxyManagementDialogOpen(true);
          }
          break;
        case "account":
          setAccountDialogOpen(true);
          break;
        case "trash":
          setTrashPageOpen(true);
          break;
        case "shortcuts":
          // Plain page render — nothing else to open.
          break;
      }
    },
    [isBwbrowserLogin],
  );

  // 登录后默认落点：云端账号 → 视频下载 → 音频处理 → 视频工具 → AI洗稿 →
  // 账号中心 → 系统设置，权限读取失败时安全落到系统设置。
  const landingAppliedRef = useRef(false);
  // 登录公告弹窗（权限组「登录提示」驱动，内容变了才弹）
  const [loginPromptOpen, setLoginPromptOpen] = useState(false);
  const [loginPromptText, setLoginPromptText] = useState("");
  const [loginPromptVersion, setLoginPromptVersion] = useState("");
  const applyLanding = useCallback(async () => {
    if (landingAppliedRef.current) return;
    landingAppliedRef.current = true;
    try {
      const user = await invoke<{
        success: boolean;
        is_super_admin?: boolean;
        permissions?: Record<string, boolean>;
        login_prompt_enabled?: boolean;
        login_prompt_text?: string;
        login_prompt_version?: string;
      }>("bwbrowser_get_current_management_user");
      const permissions = user.permissions ?? {};
      const isSuperAdmin = user.is_super_admin ?? false;
      // 登录公告：权限组「登录提示」开着且内容变了才弹（每次会话最多一次）
      if (
        shouldShowLoginPrompt(
          user.login_prompt_enabled ?? false,
          user.login_prompt_text ?? "",
          user.login_prompt_version ?? "",
        )
      ) {
        setLoginPromptText(user.login_prompt_text ?? "");
        setLoginPromptVersion(user.login_prompt_version ?? "");
        setLoginPromptOpen(true);
        markLoginPromptRead(user.login_prompt_version ?? "");
      }
      // 登录后默认落点：云端账号 → 视频下载 → 音频处理 → 视频工具 → AI洗稿 →
      // 账号中心 → 系统设置，哪个权限开就停哪里，全没开则系统设置兜底。
      const candidates: AppPage[] = [
        ...(permissions.allow_cloud_accounts
          ? ["cloudAccounts" as AppPage]
          : []),
        ...(permissions.allow_video_download
          ? ["videoDownload" as AppPage]
          : []),
        ...(isSuperAdmin || permissions.allow_audio_processor
          ? ["audioProcessor" as AppPage]
          : []),
        ...(isSuperAdmin || permissions.allow_video_tools
          ? ["videoMatcher" as AppPage]
          : []),
        ...(permissions.allow_ai_rewrite ? ["aiRewrite" as AppPage] : []),
        ...(permissions.allow_cloud_account ? ["account" as AppPage] : []),
        "settings",
      ];
      const landing = candidates[0];
      handleRailNavigate(user.success ? landing : "settings");
    } catch (error) {
      console.error("登录后读取页面权限失败:", error);
      handleRailNavigate("settings");
    }
  }, [handleRailNavigate]);

  // 方式 A：登录对话框关闭时触发（手动登录 / 自动登录）
  const onLoginDialogClose = useCallback(
    (loginOccurred?: boolean) => {
      setBwbrowserLoginDialogOpen(false);
      if (loginOccurred) void applyLanding();
    },
    [applyLanding],
  );

  // 方式 B：监听登录态变化兜底（启动时已登录、对话框未弹出等场景）
  useEffect(() => {
    if (!isBwbrowserLogin) {
      landingAppliedRef.current = false;
      return;
    }
    if (!bwbrowserLoginDialogOpen) {
      void applyLanding();
    }
  }, [isBwbrowserLogin, bwbrowserLoginDialogOpen, applyLanding]);

  const runTipAction = useCallback(
    (action: TipAction) => {
      closeTips();
      switch (action.kind) {
        case "page":
          handleRailNavigate(action.page);
          break;
        case "settings":
          // The navigation clears the section; setting it afterwards in the
          // same batch is what makes it win.
          handleRailNavigate("settings");
          setSettingsInitialSection(action.section);
          break;
        case "palette":
          setCommandPaletteOpen(true);
          break;
      }
    },
    [closeTips, handleRailNavigate],
  );

  const runShortcut = useCallback(
    (id: ShortcutId) => {
      switch (id) {
        case "openPalette":
          setCommandPaletteOpen(true);
          break;
        case "openTips":
          openTips();
          break;
        case "openShortcuts":
          handleRailNavigate("shortcuts");
          break;
        case "importProfile":
          handleRailNavigate("import");
          break;
        case "goProfiles":
          handleRailNavigate("profiles");
          break;
        case "goProxies": {
          // Mod+N: navigate first time; flip proxies↔vpns on subsequent presses.
          // handleRailNavigate("proxies"|"vpns") already updates the dialog's
          // initialTab, so we just pick the right destination.
          if (currentPage === "proxies") {
            handleRailNavigate("vpns");
          } else if (currentPage === "vpns") {
            handleRailNavigate("proxies");
          } else {
            handleRailNavigate(
              proxyManagementInitialTab === "vpns" ? "vpns" : "proxies",
            );
          }
          break;
        }
        case "goExtensions": {
          handleRailNavigate("extensions");
          break;
        }
        case "goGroups":
          handleRailNavigate("groups");
          break;
        case "goCookieBot": {
          // Mod+B: navigate first time; flip overview↔activity while already
          // there, matching how Mod+I flips the integrations tabs.
          if (currentPage === "cookieBot") {
            setCookieBotInitialTab((cur) =>
              cur === "overview" ? "activity" : "overview",
            );
          } else {
            setCookieBotInitialTab("overview");
            handleRailNavigate("cookieBot");
          }
          break;
        }
        case "goAgent": {
          // Mod+J: navigate first time; flip run↔history while already there,
          // matching how Mod+B flips the Cookie Bot tabs.
          if (currentPage === "agent") {
            setAgentInitialTab((cur) => (cur === "run" ? "history" : "run"));
          } else {
            setAgentInitialTab("run");
            handleRailNavigate("agent");
          }
          break;
        }
        case "goIntegrations": {
          // Mod+I: cycle the tabs when already on integrations, in the order
          // the dialog lists them. The Remote MCP tab only exists for a user
          // entitled to remote control, so everyone else flips api and mcp.
          if (currentPage === "integrations") {
            setIntegrationsInitialTab((cur) =>
              cur === "api"
                ? "mcp"
                : cur === "mcp" && canUseRemoteControl(cloudUser)
                  ? "remote"
                  : "api",
            );
          } else {
            handleRailNavigate("integrations");
          }
          break;
        }
        case "goAccount":
          handleRailNavigate("account");
          break;
        case "goSettings":
          handleRailNavigate("settings");
          break;
        case "goTrash":
          handleRailNavigate("trash");
          break;
      }
    },
    [
      handleRailNavigate,
      currentPage,
      proxyManagementInitialTab,
      cloudUser,
      openTips,
    ],
  );

  // Ordered list the digit shortcuts and palette consume. "__all__" is index 1
  // so Mod+1 always lands on the unfiltered view; the user's groups follow.
  const orderedGroupTargets = useMemo(
    () => [
      { id: "__all__", name: t("rail.profiles") },
      ...groupsData.map((g) => ({ id: g.id, name: g.name })),
    ],
    [groupsData, t],
  );

  const selectGroupByDigit = useCallback(
    (digit: number) => {
      const target = orderedGroupTargets[digit - 1];
      if (!target) return;
      handleRailNavigate("profiles");
      handleSelectGroup(target.id);
    },
    [orderedGroupTargets, handleRailNavigate, handleSelectGroup],
  );

  useEffect(() => {
    // Global keydown — handles Mod+1..9 group jumps first, then falls back to
    // the static SHORTCUTS table. Skipped while typing in an input, EXCEPT
    // ⌘K and ⌘/ which are meta-level shortcuts and should always be reachable.
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const tag = target?.tagName;
      const isTyping =
        tag === "INPUT" ||
        tag === "TEXTAREA" ||
        tag === "SELECT" ||
        target?.isContentEditable === true;

      const digit = matchesGroupDigit(e);
      if (digit !== null) {
        if (isTyping) return;
        if (digit - 1 >= orderedGroupTargets.length) return;
        e.preventDefault();
        selectGroupByDigit(digit);
        return;
      }

      for (const s of SHORTCUTS) {
        if (!matchesShortcut(s, e)) continue;
        if (isTyping && s.id !== "openPalette" && s.id !== "openShortcuts") {
          return;
        }
        e.preventDefault();
        runShortcut(s.id);
        return;
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [runShortcut, selectGroupByDigit, orderedGroupTargets.length]);

  // The classic cheat code pays out in sprinkles. Nothing else changes: it
  // touches no profile, setting, or file, so it is safe anywhere in the app.
  useKonamiCode(
    useCallback(() => {
      showSuccessToast(t("easterEgg.konami.title"), {
        id: "cheat-code",
        description: t("easterEgg.konami.description"),
      });
      window.dispatchEvent(new CustomEvent("bwbrowser-cheat-code"));
      if (!reducedMotion) fireSprinkleConfetti();
    }, [reducedMotion, t]),
  );

  // Check for missing binaries and offer to download them
  const checkMissingBinaries = useCallback(async () => {
    try {
      const missingBinaries = await invoke<[string, string, string][]>(
        "check_missing_binaries",
      );

      // Also check for missing GeoIP database
      const missingGeoIP = await invoke<boolean>(
        "check_missing_geoip_database",
      );

      if (missingBinaries.length > 0 || missingGeoIP) {
        if (missingBinaries.length > 0) {
          console.log("Found missing binaries:", missingBinaries);
        }
        if (missingGeoIP) {
          console.log("Found missing GeoIP database");
        }

        // Group missing binaries by browser type to avoid concurrent downloads
        const browserMap = new Map<string, string[]>();
        for (const [profileName, browser, version] of missingBinaries) {
          if (!browserMap.has(browser)) {
            browserMap.set(browser, []);
          }
          const versions = browserMap.get(browser);
          if (versions) {
            versions.push(`${version} (for ${profileName})`);
          }
        }

        // Show a toast notification about missing binaries and auto-download them
        let missingList = Array.from(browserMap.entries())
          .map(([browser, versions]) => `${browser}: ${versions.join(", ")}`)
          .join(", ");

        if (missingGeoIP) {
          if (missingList) {
            missingList += ", GeoIP database";
          } else {
            missingList = "GeoIP database";
          }
        }

        console.log(`Downloading missing components: ${missingList}`);

        try {
          // Download missing binaries and GeoIP database sequentially to prevent conflicts
          const downloaded = await invoke<string[]>(
            "ensure_all_binaries_exist",
          );
          if (downloaded.length > 0) {
            console.log(
              "Successfully downloaded missing components:",
              downloaded,
            );
          }
        } catch (downloadError) {
          console.error(
            "Failed to download missing components:",
            downloadError,
          );
        }
      }
    } catch (err: unknown) {
      console.error("Failed to check missing components:", err);
    }
  }, []);

  const [processingUrls, setProcessingUrls] = useState<Set<string>>(new Set());

  const handleUrlOpen = useCallback(
    (url: string) => {
      // Prevent duplicate processing of the same URL
      if (processingUrls.has(url)) {
        console.log("URL already being processed:", url);
        return;
      }

      setProcessingUrls((prev) => new Set(prev).add(url));

      try {
        console.log("URL received for opening:", url);

        // Always show profile selector for manual selection - never auto-open
        // Replace any existing pending URL with the new one
        setPendingUrls([{ id: Date.now().toString(), url }]);
      } finally {
        // Remove URL from processing set after a short delay to prevent rapid duplicates
        setTimeout(() => {
          setProcessingUrls((prev) => {
            const next = new Set(prev);
            next.delete(url);
            return next;
          });
        }, 1000);
      }
    },
    [processingUrls],
  );

  // Auto-update functionality - use the existing hook for compatibility
  const updateNotifications = useUpdateNotifications();
  const { checkForUpdates, isUpdating } = updateNotifications;

  useAppUpdateNotifications();

  // Check for startup URLs but only process them once
  const [hasCheckedStartupUrl, setHasCheckedStartupUrl] = useState(false);
  const checkCurrentUrl = useCallback(async () => {
    if (hasCheckedStartupUrl) return;

    try {
      const currentUrl = await getCurrent();
      if (currentUrl && currentUrl.length > 0) {
        console.log("Startup URL detected:", currentUrl[0]);
        handleUrlOpen(currentUrl[0]);
      }
    } catch (error) {
      console.error("Failed to check current URL:", error);
    } finally {
      setHasCheckedStartupUrl(true);
    }
  }, [handleUrlOpen, hasCheckedStartupUrl]);

  // Handle profile errors from useProfileEvents hook
  useEffect(() => {
    if (profilesError) {
      showErrorToast(profilesError);
    }
  }, [profilesError]);

  // Handle group errors from useGroupEvents hook
  useEffect(() => {
    if (groupsError) {
      showErrorToast(groupsError);
    }
  }, [groupsError]);

  // Handle proxy errors from useProxyEvents hook
  useEffect(() => {
    if (proxiesError) {
      showErrorToast(proxiesError);
    }
  }, [proxiesError]);

  const checkAllPermissions = useCallback(() => {
    try {
      // Wait for permissions to be initialized before checking
      if (!isInitialized) {
        return;
      }

      // Check if any permissions are not granted - prioritize missing permissions
      if (!isMicrophoneAccessGranted) {
        setCurrentPermissionType("microphone");
        setPermissionDialogOpen(true);
      } else if (!isCameraAccessGranted) {
        setCurrentPermissionType("camera");
        setPermissionDialogOpen(true);
      }
    } catch (error) {
      console.error("Failed to check permissions:", error);
    }
  }, [isMicrophoneAccessGranted, isCameraAccessGranted, isInitialized]);

  const checkNextPermission = useCallback(
    (justGranted?: PermissionType) => {
      try {
        // Treat the just-granted permission as already granted even if our
        // own usePermissions instance hasn't observed it yet — it polls on a
        // 5 s cadence and would otherwise leave the dialog stuck on the
        // permission the user just successfully granted.
        const micGranted =
          isMicrophoneAccessGranted || justGranted === "microphone";
        const camGranted = isCameraAccessGranted || justGranted === "camera";

        if (!micGranted) {
          setCurrentPermissionType("microphone");
          setPermissionDialogOpen(true);
        } else if (!camGranted) {
          setCurrentPermissionType("camera");
          setPermissionDialogOpen(true);
        } else {
          setPermissionDialogOpen(false);
        }
      } catch (error) {
        console.error("Failed to check next permission:", error);
      }
    },
    [isMicrophoneAccessGranted, isCameraAccessGranted],
  );

  const listenForUrlEvents = useCallback(async () => {
    // Collect every listener we register so that — whether setup completes or
    // throws partway through — we tear down exactly what was registered.
    // Previously the Tauri unlisten handles were discarded (so re-runs stacked
    // duplicate handlers and a single URL was handled N times), and a failing
    // listen() call would leak the listeners that had already succeeded.
    const unlisteners: Array<() => void> = [];
    let handleLogoUrlEvent: ((event: CustomEvent) => void) | undefined;
    const teardown = () => {
      for (const unlisten of unlisteners) unlisten();
      if (handleLogoUrlEvent) {
        window.removeEventListener(
          "url-open-request",
          handleLogoUrlEvent as EventListener,
        );
      }
    };

    try {
      // Listen for URL open events from the deep link handler (when app is already running)
      unlisteners.push(
        await listen<string>("url-open-request", (event) => {
          console.log("Received URL open request:", event.payload);
          handleUrlOpen(event.payload);
        }),
      );

      // Listen for show profile selector events
      unlisteners.push(
        await listen<string>("show-profile-selector", (event) => {
          console.log("Received show profile selector request:", event.payload);
          handleUrlOpen(event.payload);
        }),
      );

      // Listen for show create profile dialog events
      unlisteners.push(
        await listen<string>("show-create-profile-dialog", (event) => {
          console.log(
            "Received show create profile dialog request:",
            event.payload,
          );
          showErrorToast(t("errors.noProfilesForUrl"));
          setCreateProfileDialogOpen(true);
        }),
      );

      // Listen for video download page request（内置视频嗅探扩展入队后自动跳转）
      unlisteners.push(
        await listen("open-video-download", () => {
          setCurrentPage("videoDownload");
        }),
      );

      // Listen for custom logo click events
      handleLogoUrlEvent = (event: CustomEvent) => {
        console.log("Received logo URL event:", event.detail);
        handleUrlOpen(event.detail);
      };
      window.addEventListener(
        "url-open-request",
        handleLogoUrlEvent as EventListener,
      );

      return teardown;
    } catch (error) {
      console.error("Failed to setup URL listener:", error);
      // Tear down whatever did register before the failure so nothing leaks.
      teardown();
    }
  }, [handleUrlOpen, t]);

  const handleConfigureWayfern = useCallback((profile: BrowserProfile) => {
    setCurrentProfileForWayfernConfig(profile);
    setWayfernConfigDialogOpen(true);
  }, []);

  const handleSaveWayfernConfig = useCallback(
    async (profile: BrowserProfile, config: WayfernConfig) => {
      try {
        await invoke("update_wayfern_config", {
          profileId: profile.id,
          config,
        });
        // No need to manually reload - useProfileEvents will handle the update
        setWayfernConfigDialogOpen(false);
      } catch (err: unknown) {
        console.error("Failed to update wayfern config:", err);
        showErrorToast(
          t("errors.updateWayfernConfigFailed", { error: JSON.stringify(err) }),
        );
        throw err;
      }
    },
    [t],
  );

  const handleCreateProfile = useCallback(
    async (profileData: {
      name: string;
      browserStr: BrowserTypeString;
      version: string;
      releaseType: string;
      proxyId?: string;
      vpnId?: string;
      wayfernConfig?: WayfernConfig;
      groupId?: string;
      extensionGroupId?: string;
      ephemeral?: boolean;
      dnsBlocklist?: string;
      launchHook?: string;
      password?: string;
    }) => {
      try {
        const profile = await invoke<BrowserProfile>(
          "create_browser_profile_new",
          {
            name: profileData.name,
            browserStr: profileData.browserStr,
            version: profileData.version,
            releaseType: profileData.releaseType,
            proxyId: profileData.proxyId,
            vpnId: profileData.vpnId,
            wayfernConfig: profileData.wayfernConfig,
            groupId:
              profileData.groupId ??
              (selectedGroupId && selectedGroupId !== "__all__"
                ? selectedGroupId
                : undefined),
            ephemeral: profileData.ephemeral,
            dnsBlocklist: profileData.dnsBlocklist,
            launchHook: profileData.launchHook,
          },
        );

        if (profileData.extensionGroupId) {
          try {
            await invoke("assign_extension_group_to_profile", {
              profileId: profile.id,
              extensionGroupId: profileData.extensionGroupId,
            });
          } catch (err) {
            console.error("Failed to assign extension group:", err);
          }
        }

        if (profileData.password && !profileData.ephemeral) {
          try {
            await invoke("set_profile_password", {
              profileId: profile.id,
              password: profileData.password,
            });
          } catch (err) {
            showErrorToast(
              t("errors.setProfilePasswordFailed", {
                error: translateBackendError(t, err),
              }),
            );
          }
        }

        // No need to manually reload - useProfileEvents will handle the update
      } catch (error) {
        showErrorToast(
          t("errors.createProfileFailed", {
            error: translateBackendError(t, error),
          }),
        );
        // Rethrow so the create dialog keeps itself open (its own handler
        // skips closing on error), letting the user fix the proxy/VPN and retry.
        throw error;
      }
    },
    [selectedGroupId, t],
  );

  // Unattended launches — REST and MCP automation — are the only ones the
  // backend gate lets past a measured mismatch, because there is no dialog for
  // them to answer. Without a listener that finding was emitted into the void.
  useEffect(() => {
    const unlisten = listen<ConsistencyResult>(
      "fingerprint-consistency-warning",
      (event) => {
        const { exit_timezone, fingerprint_timezone } = event.payload;
        showErrorToast(t("backendErrors.fingerprintExitMismatch"), {
          description:
            exit_timezone && fingerprint_timezone
              ? t("consistencyWarning.timezoneDetail", {
                  exit: exit_timezone,
                  fingerprint: fingerprint_timezone,
                })
              : undefined,
          id: `fingerprint-mismatch-${exit_timezone ?? "unknown"}`,
        });
      },
    );
    return () => {
      void unlisten.then((fn) => {
        fn();
      });
    };
  }, [t]);

  // The third state. The gate reached the exit but the fingerprint declares no
  // value to compare it against, so nothing was verified, which is not a
  // mismatch and never blocks, but is not the clean bill of health that
  // reporting nothing would imply.
  useEffect(() => {
    const unlisten = listen<ConsistencyResult>(
      "fingerprint-consistency-unverified",
      (event) => {
        const { unverified, exit_timezone, exit_country_code } = event.payload;
        if (unverified.length === 0) {
          return;
        }
        showErrorToast(t("consistencyWarning.unverifiedTitle"), {
          description: unverified.includes("timezone")
            ? t("consistencyWarning.unverifiedTimezoneDetail", {
                exit: exit_timezone ?? exit_country_code ?? "?",
              })
            : t("consistencyWarning.unverifiedLanguageDetail", {
                country: exit_country_code ?? "?",
              }),
          id: `fingerprint-unverified-${unverified.join("-")}`,
        });
      },
    );
    return () => {
      void unlisten.then((fn) => {
        fn();
      });
    };
  }, [t]);

  // Show the queue's head, and how many are waiting behind it.
  const syncGateUi = useCallback(() => {
    const queue = gateQueueRef.current;
    setGateState(
      queue.length > 0
        ? { id: queue[0].id, req: queue[0].req, remaining: queue.length - 1 }
        : null,
    );
  }, []);

  const requestGateDecision = useCallback(
    (req: GateRequest, runId?: number): Promise<GateDecision> => {
      const blanket = blanketGateDecisionRef.current;
      const isBlocking = req.findings.fingerprint !== null;
      if (
        blanket &&
        blanket.runId === runId &&
        (blanket.coversBlocking || !isBlocking)
      ) {
        // A blanket answer covers only whether to launch. The acknowledgements
        // it carried were about the first profile's specific mismatch and
        // extensions, and must not be persisted against profiles the user
        // never saw.
        return Promise.resolve({
          ...blanket.decision,
          ackFingerprint: false,
          ackExtensionKeys: [],
        });
      }
      return new Promise<GateDecision>((resolve) => {
        gateRequestSeqRef.current += 1;
        gateQueueRef.current.push({
          id: gateRequestSeqRef.current,
          req,
          runId,
          resolve,
        });
        syncGateUi();
      });
    },
    [syncGateUi],
  );

  const settleGate = useCallback(
    (decision: GateDecision) => {
      const entry = gateQueueRef.current.shift();
      if (!entry) {
        return;
      }
      entry.resolve(decision);
      if (decision.applyToRemaining) {
        const coversBlocking = entry.req.findings.fingerprint !== null;
        // Only a bulk run gets a standing blanket, and it claims the run the
        // answered dialog belonged to — never whichever run happens to be in
        // flight when the dialog is settled. Outside a run there is nothing to
        // scope one to, and a session-wide blanket would silently answer
        // unrelated launches later. The queue is still drained either way,
        // which is what the checkbox actually promises.
        if (entry.runId !== undefined) {
          blanketGateDecisionRef.current = {
            decision,
            coversBlocking,
            runId: entry.runId,
          };
        }
        // Drain the queue rather than leaving promises pending forever — but
        // only those the blanket actually covers. A hard block still deserves
        // its own dialog even after the user blanket-approved a warning, and a
        // launch started outside this run was never part of the answer.
        const remaining = gateQueueRef.current.splice(0);
        const kept = [];
        for (const queued of remaining) {
          const covered =
            queued.runId === entry.runId &&
            (coversBlocking || queued.req.findings.fingerprint === null);
          if (!covered) {
            kept.push(queued);
            continue;
          }
          queued.resolve({
            ...decision,
            ackFingerprint: false,
            ackExtensionKeys: [],
          });
        }
        gateQueueRef.current = kept;
      }
      syncGateUi();
    },
    [syncGateUi],
  );

  const persistGateAcks = useCallback(
    async (profileId: string, decision: GateDecision) => {
      // Only on proceed. Cancel is the autofocused default action, so a stray
      // Enter would otherwise permanently disarm the gate for this profile.
      if (!decision.proceed) {
        return;
      }
      if (!decision.ackFingerprint && decision.ackExtensionKeys.length === 0) {
        return;
      }
      try {
        await invoke("ack_launch_gate", {
          profileId,
          ackFingerprint: decision.ackFingerprint,
          ackExtensionKeys: decision.ackExtensionKeys,
        });
      } catch (err) {
        console.warn("Failed to persist launch gate acknowledgement:", err);
      }
    },
    [],
  );

  const launchProfile = useCallback(
    async (
      profile: BrowserProfile,
      opts?: { bulkRunId?: number },
    ): Promise<LaunchResult> => {
      console.log("Starting launch for profile:", profile.name);

      // Password-protected: must be unlocked before launch
      if (profile.password_protected) {
        try {
          const isLocked = await invoke<boolean>("is_profile_locked", {
            profileId: profile.id,
          });
          if (isLocked) {
            pendingLaunchAfterUnlockRef.current = profile;
            setPasswordDialogMode("unlock");
            setPasswordDialogProfile(profile);
            return { status: "cancelled" };
          }
        } catch (err) {
          console.error("Failed to check profile lock state:", err);
        }
      }

      // Show one-time warning about window resizing for fingerprinted browsers
      if (profile.browser === "wayfern") {
        try {
          const dismissed = await invoke<boolean>(
            "get_window_resize_warning_dismissed",
          );
          if (!dismissed) {
            const proceed = await new Promise<boolean>((resolve) => {
              windowResizeWarningResolver.current = resolve;
              setWindowResizeWarningOpen(true);
            });
            if (!proceed) {
              return { status: "cancelled" };
            }
          }
        } catch (error) {
          console.error("Failed to check window resize warning:", error);
        }
      }

      // Tier 1: purely local checks — an extension scan and a cached exit
      // verdict. No network, no worker started, so a profile whose exit is
      // already known blocks before the launch touches anything.
      let consentToken: string | null = null;
      // Kept for the tier-2 dialog below: the extensions are the same ones,
      // and a mismatch measured mid-launch is exactly when knowing that one of
      // them can change the proxy matters most. Minus anything the user just
      // acknowledged, so a box they ticked seconds ago is not shown again.
      let localChecks: PreLaunchChecks | null = null;
      let ackedExtensionKeys: string[] = [];
      try {
        // One-shot migration of the old per-profile "don't warn again" flag,
        // so a user who already dismissed this profile isn't hard-blocked by
        // the new gate. Granted against the profile's current exit, which is
        // the mismatch they were looking at when they dismissed it.
        const legacySkipKey = `consistency-warn-skip-${profile.id}`;
        if (localStorage.getItem(legacySkipKey) === "1") {
          await invoke("ack_launch_gate", {
            profileId: profile.id,
            ackFingerprint: true,
            ackExtensionKeys: [],
          }).catch((err: unknown) => {
            console.warn("Failed to migrate consistency skip flag:", err);
          });
          localStorage.removeItem(legacySkipKey);
        }

        const checks = await invoke<PreLaunchChecks>(
          "get_profile_pre_launch_checks",
          { profileId: profile.id },
        );
        localChecks = checks;
        const blocked =
          checks.consistency.checked && !checks.consistency.consistent;
        if (blocked || checks.vpn_extensions.length > 0) {
          const decision = await requestGateDecision(
            {
              profile,
              findings: {
                vpnExtensions: checks.vpn_extensions,
                scanState: checks.scan_state,
                fingerprint: blocked ? checks.consistency : null,
                measurementUnreliable: checks.exit_measurement_unreliable,
                probePending: checks.exit_probe_pending,
                unverified: checks.exit_unverified,
              },
            },
            opts?.bulkRunId,
          );
          await persistGateAcks(profile.id, decision);
          if (!decision.proceed) {
            return { status: "cancelled" };
          }
          ackedExtensionKeys = decision.ackExtensionKeys;
          consentToken = checks.consent_token;
        }
      } catch (err) {
        // Same posture as the password and window-resize gates: a check that
        // cannot run must not make profiles unlaunchable.
        console.warn("Pre-launch checks failed, launching anyway:", err);
      }

      try {
        const result = await invoke<BrowserProfile>("launch_browser_profile", {
          profile,
          consentToken,
        });
        console.log("Successfully launched profile:", result.name);
        return { status: "launched" };
      } catch (err: unknown) {
        // Tier 2: the enforcing gate measured the exit mid-launch and stopped
        // before spawning the browser. Offer the same decision, then retry
        // exactly once with the token it minted — bounded, so a gate loop is
        // structurally impossible.
        const parsed = parseBackendError(err);
        if (parsed?.code === "FINGERPRINT_EXIT_MISMATCH") {
          const decision = await requestGateDecision(
            {
              profile,
              findings: {
                vpnExtensions: (localChecks?.vpn_extensions ?? []).filter(
                  (ext) => !ackedExtensionKeys.includes(ext.key),
                ),
                scanState: localChecks?.scan_state ?? "scanned",
                fingerprint: consistencyFromErrorParams(parsed.params),
                measurementUnreliable:
                  localChecks?.exit_measurement_unreliable ?? false,
                probePending: false,
                unverified: localChecks?.exit_unverified ?? [],
              },
            },
            opts?.bulkRunId,
          );
          await persistGateAcks(profile.id, decision);
          if (!decision.proceed) {
            return { status: "cancelled" };
          }
          try {
            await invoke<BrowserProfile>("launch_browser_profile", {
              profile,
              consentToken: parsed.params?.token ?? null,
            });
            return { status: "launched" };
          } catch (retryErr: unknown) {
            showErrorToast(
              t("errors.launchBrowserFailed", {
                error: translateBackendError(t, retryErr),
              }),
            );
            return { status: "blocked" };
          }
        }

        console.error("Failed to launch browser:", err);
        const errorMessage = translateBackendError(t, err);
        showErrorToast(
          t("errors.launchBrowserFailed", { error: errorMessage }),
        );
        throw err;
      }
    },
    [persistGateAcks, requestGateDecision, t],
  );

  const handleCloneProfile = useCallback((profile: BrowserProfile) => {
    setCloneProfile(profile);
  }, []);

  const handleSetPassword = useCallback((profile: BrowserProfile) => {
    pendingLaunchAfterUnlockRef.current = null;
    setPasswordDialogMode("set");
    setPasswordDialogProfile(profile);
  }, []);

  const handleChangePassword = useCallback((profile: BrowserProfile) => {
    pendingLaunchAfterUnlockRef.current = null;
    setPasswordDialogMode("change");
    setPasswordDialogProfile(profile);
  }, []);

  const handleRemovePassword = useCallback((profile: BrowserProfile) => {
    pendingLaunchAfterUnlockRef.current = null;
    setPasswordDialogMode("remove");
    setPasswordDialogProfile(profile);
  }, []);

  const handleDeleteProfile = useCallback(
    async (profile: BrowserProfile) => {
      console.log("Attempting to delete profile:", profile.name);

      try {
        // First check if the browser is running for this profile
        const isRunning = await invoke<boolean>("check_browser_status", {
          profile,
        });

        if (isRunning) {
          showErrorToast(t("errors.cannotDeleteRunningProfile"));
          return;
        }

        // Attempt to delete the profile
        await invoke("delete_profile", { profileId: profile.id });
        console.log("Profile deletion command completed successfully");

        // No need to manually reload - useProfileEvents will handle the update
        console.log("Profile deleted successfully");
      } catch (err: unknown) {
        console.error("Failed to delete profile:", err);
        showErrorToast(
          t("errors.deleteProfileFailed", {
            error: translateBackendError(t, err),
          }),
        );
      }
    },
    [t],
  );

  const handleRenameProfile = useCallback(
    async (profileId: string, newName: string) => {
      try {
        await invoke("rename_profile", { profileId, newName });
        // No need to manually reload - useProfileEvents will handle the update
      } catch (err: unknown) {
        console.error("Failed to rename profile:", err);
        showErrorToast(
          t("errors.renameProfileFailed", { error: JSON.stringify(err) }),
        );
        throw err;
      }
    },
    [t],
  );

  const handleKillProfile = useCallback(
    async (profile: BrowserProfile) => {
      console.log("Starting kill for profile:", profile.name);

      try {
        await invoke("kill_browser_profile", { profile });
        console.log("Successfully killed profile:", profile.name);
        // No need to manually reload - useProfileEvents will handle the update
      } catch (err: unknown) {
        console.error("Failed to kill browser:", err);
        const errorMessage = err instanceof Error ? err.message : String(err);
        showErrorToast(t("errors.killBrowserFailed", { error: errorMessage }));
        // Re-throw the error so the table component can handle loading state cleanup
        throw err;
      }
    },
    [t],
  );

  const handleDeleteSelectedProfiles = useCallback(
    async (profileIds: string[]) => {
      try {
        await invoke("delete_selected_profiles", { profileIds });
        // No need to manually reload - useProfileEvents will handle the update
      } catch (err: unknown) {
        console.error("Failed to delete selected profiles:", err);
        showErrorToast(
          t("errors.deleteSelectedProfilesFailed", {
            error: JSON.stringify(err),
          }),
        );
      }
    },
    [t],
  );

  const handleAssignProfilesToGroup = useCallback((profileIds: string[]) => {
    setSelectedProfilesForGroup(profileIds);
    setGroupAssignmentDialogOpen(true);
  }, []);

  const handleDropProfilesToGroup = useCallback(
    async (profileIds: string[], groupId: string | null) => {
      const targets = profiles.filter((profile) =>
        profileIds.includes(profile.id),
      );
      if (
        targets.length !== profileIds.length ||
        targets.some(
          (profile) =>
            profile.process_id != null || runningProfiles.has(profile.id),
        ) ||
        (groupId !== null && !groupsData.some((group) => group.id === groupId))
      ) {
        showErrorToast(t("profileMotion.dragUnavailable"));
        return false;
      }
      try {
        await invoke("assign_profiles_to_group", { profileIds, groupId });
        setSelectedProfiles((selected) =>
          selected.filter((id) => !profileIds.includes(id)),
        );
        showSuccessToast(
          t("groups.assignSuccess", {
            count: profileIds.length,
            group:
              groupsData.find((group) => group.id === groupId)?.name ??
              t("groups.noGroup"),
          }),
        );
        return true;
      } catch (error) {
        showErrorToast(translateBackendError(t, error));
        return false;
      } finally {
        // The backend can reject after writing an earlier member of the batch.
        // Refresh both views even on failure so counts and placement stay true.
        await Promise.allSettled([loadProfiles(), loadGroups()]);
      }
    },
    [profiles, runningProfiles, groupsData, loadProfiles, loadGroups, t],
  );

  const handleBulkDelete = useCallback(() => {
    if (selectedProfiles.length === 0) return;
    setShowBulkDeleteConfirmation(true);
  }, [selectedProfiles]);

  const confirmBulkDelete = useCallback(async () => {
    if (selectedProfiles.length === 0) return;

    setIsBulkDeleting(true);
    try {
      await invoke("delete_selected_profiles", {
        profileIds: selectedProfiles,
      });
      // No need to manually reload - useProfileEvents will handle the update
      setSelectedProfiles([]);
      setShowBulkDeleteConfirmation(false);
    } catch (error) {
      console.error("Failed to delete selected profiles:", error);
      showErrorToast(
        t("errors.deleteSelectedProfilesFailed", {
          error: JSON.stringify(error),
        }),
      );
    } finally {
      setIsBulkDeleting(false);
    }
  }, [selectedProfiles, t]);

  const handleBulkGroupAssignment = useCallback(() => {
    if (selectedProfiles.length === 0) return;
    handleAssignProfilesToGroup(selectedProfiles);
    setSelectedProfiles([]);
  }, [selectedProfiles, handleAssignProfilesToGroup]);

  const handleAssignExtensionGroup = useCallback((profileIds: string[]) => {
    setSelectedProfilesForExtensionGroup(profileIds);
    setExtensionGroupAssignmentDialogOpen(true);
  }, []);

  const handleBulkExtensionGroupAssignment = useCallback(() => {
    if (selectedProfiles.length === 0) return;
    handleAssignExtensionGroup(selectedProfiles);
    setSelectedProfiles([]);
  }, [selectedProfiles, handleAssignExtensionGroup]);

  const handleExtensionGroupAssignmentComplete = useCallback(() => {
    setExtensionGroupAssignmentDialogOpen(false);
    setSelectedProfilesForExtensionGroup([]);
  }, []);

  const handleAssignProfilesToProxy = useCallback((profileIds: string[]) => {
    setSelectedProfilesForProxy(profileIds);
    setProxyAssignmentDialogOpen(true);
  }, []);

  const handleBulkProxyAssignment = useCallback(() => {
    if (selectedProfiles.length === 0) return;
    handleAssignProfilesToProxy(selectedProfiles);
    setSelectedProfiles([]);
  }, [selectedProfiles, handleAssignProfilesToProxy]);

  const handleBulkProxyDistribution = useCallback(() => {
    if (selectedProfiles.length === 0) return;
    setSelectedProfilesForDistribution(selectedProfiles);
    setProxyDistributionDialogOpen(true);
  }, [selectedProfiles]);

  const handleBulkCopyCookies = useCallback(() => {
    if (selectedProfiles.length === 0) return;
    const eligibleProfiles = profiles.filter(
      (p) => selectedProfiles.includes(p.id) && p.browser === "wayfern",
    );
    if (eligibleProfiles.length === 0) {
      showErrorToast(t("errors.cookieCopyUnsupportedBrowser"));
      return;
    }
    setSelectedProfilesForCookies(eligibleProfiles.map((p) => p.id));
    setCookieCopyDialogOpen(true);
  }, [selectedProfiles, profiles, t]);

  const [pendingBulkAction, setPendingBulkAction] = useState<{
    action: "run" | "stop";
    profiles: BrowserProfile[];
  } | null>(null);
  const [isBulkActing, setIsBulkActing] = useState(false);

  const executeBulkRun = useCallback(
    async (targets: BrowserProfile[]) => {
      setIsBulkActing(true);
      blanketGateDecisionRef.current = null;
      bulkRunIdRef.current += 1;
      const runId = bulkRunIdRef.current;
      try {
        const results = await Promise.allSettled(
          targets.map((p) => launchProfile(p, { bulkRunId: runId })),
        );
        const stopped = results.filter(
          (r) => r.status === "fulfilled" && r.value.status !== "launched",
        ).length;
        if (stopped > 0) {
          // Previously a declined launch resolved to undefined, so allSettled
          // reported success and the user was told nothing.
          showErrorToast(
            t("prelaunchGate.cancelledSummary", {
              cancelled: stopped,
              total: targets.length,
            }),
          );
        }
        setSelectedProfiles([]);
      } finally {
        blanketGateDecisionRef.current = null;
        setIsBulkActing(false);
        setPendingBulkAction(null);
      }
    },
    [launchProfile, t],
  );

  const executeBulkStop = useCallback(
    async (targets: BrowserProfile[]) => {
      setIsBulkActing(true);
      try {
        await Promise.allSettled(targets.map((p) => handleKillProfile(p)));
        setSelectedProfiles([]);
      } finally {
        setIsBulkActing(false);
        setPendingBulkAction(null);
      }
    },
    [handleKillProfile],
  );

  // Bulk run/stop only touch eligible profiles (run: not already running;
  // stop: currently running). An empty result shows a toast instead of a silent
  // no-op (guard), and 10+ targets require confirmation before launching/stopping.
  const handleBulkRun = useCallback(() => {
    if (selectedProfiles.length === 0) return;
    const targets = profiles.filter(
      (p) => selectedProfiles.includes(p.id) && !runningProfiles.has(p.id),
    );
    if (targets.length === 0) {
      showErrorToast(t("profiles.bulkRun.noneToRun"));
      return;
    }
    if (targets.length >= 10) {
      setPendingBulkAction({ action: "run", profiles: targets });
      return;
    }
    void executeBulkRun(targets);
  }, [selectedProfiles, profiles, runningProfiles, executeBulkRun, t]);

  const handleBulkStop = useCallback(() => {
    if (selectedProfiles.length === 0) return;
    const targets = profiles.filter(
      (p) => selectedProfiles.includes(p.id) && runningProfiles.has(p.id),
    );
    if (targets.length === 0) {
      showErrorToast(t("profiles.bulkStop.noneToStop"));
      return;
    }
    if (targets.length >= 10) {
      setPendingBulkAction({ action: "stop", profiles: targets });
      return;
    }
    void executeBulkStop(targets);
  }, [selectedProfiles, profiles, runningProfiles, executeBulkStop, t]);

  const handleCopyCookiesToProfile = useCallback((profile: BrowserProfile) => {
    setSelectedProfilesForCookies([profile.id]);
    setCookieCopyDialogOpen(true);
  }, []);

  const handleOpenCookieManagement = useCallback((profile: BrowserProfile) => {
    setCurrentProfileForCookieManagement(profile);
    setCookieManagementDialogOpen(true);
  }, []);

  const handleGroupAssignmentComplete = useCallback(() => {
    // No need to manually reload - useProfileEvents will handle the update
    setGroupAssignmentDialogOpen(false);
    setSelectedProfilesForGroup([]);
  }, []);

  const handleProxyAssignmentComplete = useCallback(() => {
    // No need to manually reload - useProfileEvents will handle the update
    setProxyAssignmentDialogOpen(false);
    setSelectedProfilesForProxy([]);
  }, []);

  const handleGroupManagementComplete = useCallback(async () => {
    // No need to manually reload - useProfileEvents will handle the update
  }, []);

  const handleOpenProfileSyncDialog = useCallback((profile: BrowserProfile) => {
    setCurrentProfileForSync(profile);
    setProfileSyncDialogOpen(true);
  }, []);

  const handleToggleProfileSync = useCallback(
    async (profile: BrowserProfile) => {
      try {
        const enabling = !profile.sync_mode || profile.sync_mode === "Disabled";
        await invoke("set_profile_sync_mode", {
          profileId: profile.id,
          syncMode: enabling ? "Regular" : "Disabled",
        });
        showSuccessToast(
          t(enabling ? "sync.enabledToast" : "sync.disabledToast"),
          {
            description: t(
              enabling ? "sync.enabledDescription" : "sync.disabledDescription",
            ),
          },
        );
      } catch (error) {
        console.error("Failed to toggle sync:", error);
        showErrorToast(t("errors.updateSyncSettingsFailed"));
      }
    },
    [t],
  );

  useEffect(() => {
    let disposed = false;
    let unlistenStatus: (() => void) | undefined;
    let unlistenProgress: (() => void) | undefined;
    const profilesWithTransfer = new Set<string>();
    void (async () => {
      try {
        unlistenStatus = await listen<{
          profile_id: string;
          status: string;
          error?: string;
          profile_name?: string;
        }>("profile-sync-status", (event) => {
          const { profile_id, status, error, profile_name } = event.payload;
          const toastId = `sync-${profile_id}`;
          const profile = profiles.find((p) => p.id === profile_id);
          const name =
            profile_name || profile?.name || t("common.labels.unknownProfile");

          if (status === "synced") {
            dismissToast(toastId);
            if (profilesWithTransfer.has(profile_id)) {
              profilesWithTransfer.delete(profile_id);
              showSuccessToast(t("sync.toast.profileSynced", { name }));
            }
          } else if (status === "error") {
            dismissToast(toastId);
            profilesWithTransfer.delete(profile_id);
            showErrorToast(
              error
                ? t("sync.toast.profileSyncFailedWithError", { name, error })
                : t("sync.toast.profileSyncFailed", { name }),
            );
          }
        });

        unlistenProgress = await listen<{
          profile_id: string;
          phase: string;
          total_files?: number;
          total_bytes?: number;
          completed_files?: number;
          completed_bytes?: number;
          speed_bytes_per_sec?: number;
          eta_seconds?: number;
          failed_count?: number;
          profile_name?: string;
        }>("profile-sync-progress", (event) => {
          const payload = event.payload;
          const toastId = `sync-${payload.profile_id}`;
          const profile = profiles.find((p) => p.id === payload.profile_id);
          const name =
            payload.profile_name ||
            profile?.name ||
            t("common.labels.unknownProfile");

          if (
            payload.phase === "started" ||
            payload.phase === "uploading" ||
            payload.phase === "downloading"
          ) {
            profilesWithTransfer.add(payload.profile_id);
            showSyncProgressToast(
              name,
              {
                completed_files: payload.completed_files ?? 0,
                total_files: payload.total_files ?? 0,
                completed_bytes: payload.completed_bytes ?? 0,
                total_bytes: payload.total_bytes ?? 0,
                speed_bytes_per_sec: payload.speed_bytes_per_sec ?? 0,
                eta_seconds: payload.eta_seconds ?? 0,
                failed_count: payload.failed_count ?? 0,
                phase: payload.phase,
              },
              { id: toastId, profileId: payload.profile_id },
            );
          }
        });
        // If the effect was torn down while we were awaiting the listeners,
        // unlisten immediately — the cleanup below already ran and would have
        // missed these handles. (Tauri unlisten is safe to call more than once.)
        if (disposed) {
          unlistenStatus?.();
          unlistenProgress?.();
        }
      } catch (error) {
        console.error("Failed to listen for sync events:", error);
      }
    })();
    return () => {
      disposed = true;
      if (unlistenStatus) unlistenStatus();
      if (unlistenProgress) unlistenProgress();
    };
  }, [profiles, t]);

  useEffect(() => {
    // Listen for URL open events. Guard against the effect tearing down (or
    // re-running) before the async listener setup resolves: if that happens,
    // run the cleanup as soon as it's available so the listeners never leak.
    let cleanup: (() => void) | undefined;
    let disposed = false;
    void listenForUrlEvents().then((cleanupFn) => {
      if (disposed) {
        cleanupFn?.();
        return;
      }
      cleanup = cleanupFn;
    });

    // Check for startup URLs (when app was launched as default browser)
    void checkCurrentUrl();

    // Set up periodic update checks (every 30 minutes)
    const updateInterval = setInterval(
      () => {
        void checkForUpdates();
      },
      30 * 60 * 1000,
    );

    // Check for missing binaries after initial profile load
    if (!profilesLoading && profiles.length > 0) {
      void checkMissingBinaries();
    }

    // Proactively download Wayfern if not already available
    if (!profilesLoading) {
      void invoke("ensure_active_browsers_downloaded").catch((err: unknown) => {
        console.error("Failed to auto-download browsers:", err);
      });
    }

    return () => {
      disposed = true;
      clearInterval(updateInterval);
      cleanup?.();
    };
  }, [
    checkForUpdates,
    listenForUrlEvents,
    checkCurrentUrl,
    checkMissingBinaries,
    profilesLoading,
    profiles.length,
  ]);

  // E2E encryption listeners — surface password-required prompts and rollover
  // progress so the user isn't left guessing whether sealing finished.
  useEffect(() => {
    let disposed = false;
    let unlistenRequired: (() => void) | undefined;
    let unlistenStarted: (() => void) | undefined;
    let unlistenProgress: (() => void) | undefined;
    let unlistenCompleted: (() => void) | undefined;
    let unlistenWayfernBlocked: (() => void) | undefined;
    let unlistenMcpLocalDeprecated: (() => void) | undefined;
    let unlistenMcpLocalMigrated: (() => void) | undefined;

    void (async () => {
      unlistenRequired = await listen(
        "profile-sync-e2e-password-required",
        () => {
          showToast({
            id: "e2e-password-required",
            type: "error",
            title: t("encryption.required.title"),
            description: t("encryption.required.description"),
            duration: 12000,
            action: {
              label: t("encryption.required.openSettings"),
              onClick: () => {
                setSettingsDialogOpen(true);
                setCurrentPage("settings");
              },
            },
          });
        },
      );

      unlistenStarted = await listen("e2e-rollover-started", () => {
        showToast({
          id: "e2e-rollover",
          type: "loading",
          title: t("encryption.rollover.startedTitle"),
          description: t("encryption.rollover.startedDescription"),
          duration: Number.POSITIVE_INFINITY,
        });
      });

      unlistenProgress = await listen<{
        stage: string;
        done: number;
        total: number;
      }>("e2e-rollover-progress", (event) => {
        const { stage, done, total } = event.payload;
        showToast({
          id: "e2e-rollover",
          type: "loading",
          title: t("encryption.rollover.progressTitle", {
            stage: t(`encryption.rollover.stage.${stage}`),
          }),
          description: t("encryption.rollover.progressDescription", {
            done,
            total,
          }),
          duration: Number.POSITIVE_INFINITY,
        });
      });

      unlistenCompleted = await listen("e2e-rollover-completed", () => {
        showToast({
          id: "e2e-rollover",
          type: "success",
          title: t("encryption.rollover.completedTitle"),
          description: t("encryption.rollover.completedDescription"),
          duration: 5000,
        });
      });

      unlistenWayfernBlocked = await listen("wayfern-paid-blocked", () => {
        showToast({
          id: "wayfern-paid-blocked",
          type: "error",
          title: t("wayfernBlocked.title"),
          description: t("wayfernBlocked.description"),
          duration: 15000,
        });
      });

      // Local MCP is removed in favour of remote MCP. Something tried to reach
      // the removed local server (a client still pointing at the old port, or
      // an in-app attempt): tell the user plainly, once, where to go instead.
      unlistenMcpLocalDeprecated = await listen("mcp-local-deprecated", () => {
        showToast({
          id: "mcp-local-deprecated",
          type: "error",
          title: t("mcpLocalDeprecated.title"),
          description: t("mcpLocalDeprecated.description"),
          duration: 15000,
        });
      });

      // Their clients were moved to remote MCP for them (paid accounts). A
      // success note so the change is visible rather than silent.
      unlistenMcpLocalMigrated = await listen<{ migrated?: number }>(
        "mcp-local-migrated",
        (event) => {
          const migrated = event.payload?.migrated ?? 0;
          if (migrated <= 0) return;
          showToast({
            id: "mcp-local-migrated",
            type: "success",
            title: t("mcpLocalMigrated.title"),
            description: t("mcpLocalMigrated.description", { count: migrated }),
            duration: 12000,
          });
        },
      );

      // If the effect was torn down mid-setup, the cleanup below already ran
      // before these handles existed — unlisten them now so nothing leaks.
      if (disposed) {
        unlistenRequired?.();
        unlistenStarted?.();
        unlistenProgress?.();
        unlistenCompleted?.();
        unlistenWayfernBlocked?.();
        unlistenMcpLocalDeprecated?.();
        unlistenMcpLocalMigrated?.();
      }
    })();

    return () => {
      disposed = true;
      unlistenRequired?.();
      unlistenStarted?.();
      unlistenProgress?.();
      unlistenCompleted?.();
      unlistenWayfernBlocked?.();
      unlistenMcpLocalDeprecated?.();
      unlistenMcpLocalMigrated?.();
    };
  }, [t]);

  // Re-check Wayfern terms when a browser download completes
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    const setup = async () => {
      unlisten = await listen<{ stage: string }>(
        "download-progress",
        (event) => {
          if (event.payload.stage === "completed") {
            void checkTerms();
          }
        },
      );
    };
    void setup();
    return () => {
      if (unlisten) unlisten();
    };
  }, [checkTerms]);

  // Check permissions when they are initialized. During first-run onboarding
  // the welcome flow requests permissions, so the standalone dialog is deferred
  // until we know this isn't a first-run onboarding.
  useEffect(() => {
    if (isInitialized && firstRunOnboarding === false) {
      checkAllPermissions();
    }
  }, [isInitialized, firstRunOnboarding, checkAllPermissions]);

  // Check self-hosted sync config on mount and when cloud user changes
  useEffect(() => {
    void checkSelfHostedSync();
  }, [checkSelfHostedSync]);

  // A profile stores ids, and the query asks about names, so the matcher is
  // handed the resolution up front. Built off the entity lists rather than off
  // `profiles`, because the alternative — a .find() per row per term — is
  // O(profiles x entities) on every single keystroke.
  const searchContext = useMemo<ProfileSearchContext>(
    () => ({
      groupNames: new Map(groupsData.map((g) => [g.id, g.name])),
      proxyNames: new Map(storedProxies.map((p) => [p.id, p.name])),
      vpnNames: new Map(vpnConfigs.map((v) => [v.id, v.name])),
      extensionGroupNames: new Map(extensionGroups.map((e) => [e.id, e.name])),
      runningProfiles,
    }),
    [groupsData, storedProxies, vpnConfigs, extensionGroups, runningProfiles],
  );

  // Filter data by selected group and search query. The two are independent
  // controls and both apply: the rail narrows to a group, the query narrows
  // within whatever the rail left.
  const filteredProfiles = useMemo(() => {
    // "__all__" is a virtual filter that shows every profile (including
    // ungrouped ones). Any other value is a real group id; ungrouped profiles
    // only show through "All".
    const inGroup =
      !selectedGroupId || selectedGroupId === "__all__"
        ? profiles
        : profiles.filter((profile) => profile.group_id === selectedGroupId);

    const parsed = parseProfileSearch(searchQuery);
    if (parsed.isEmpty) return inGroup;
    return inGroup.filter((profile) =>
      matchesProfile(profile, parsed, searchContext),
    );
  }, [profiles, selectedGroupId, searchQuery, searchContext]);

  // Update loading states
  const isLoading = profilesLoading || groupsLoading || proxiesLoading;

  const subPageTitle =
    currentPage === "profiles"
      ? undefined
      : currentPage === "import"
        ? t("pageTitle.import")
        : t(`pageTitle.${currentPage}`);

  return (
    <>
      {/* 登录对话框 — 始终渲染在最外层 */}
      {pendingUrls.length === 0 && (
        <BwbrowserLoginDialog
          isOpen={bwbrowserLoginDialogOpen}
          hideCloseButton={false}
          onClose={onLoginDialogClose}
        />
      )}

      {/* 登录对话框打开时不渲染主窗口，登录关闭后才显示主界面 */}
      {!bwbrowserLoginDialogOpen && (isBwbrowserLogin || cloudUser) ? (
        <ProfileGroupDragProvider
          enabled={currentPage === "profiles"}
          onAssign={handleDropProfilesToGroup}
        >
          <div className="flex h-dvh flex-col bg-background font-(family-name:--font-geist-sans)">
            <CloseConfirmDialog />
            <HomeHeader
              onCreateProfileDialogOpen={setCreateProfileDialogOpen}
              searchQuery={searchQuery}
              onSearchQueryChange={setSearchQuery}
              groups={groupsData}
              totalProfiles={profiles.length}
              selectedGroupId={selectedGroupId}
              onGroupSelect={handleSelectGroup}
              pageTitle={subPageTitle}
              baowenkuTab={{
                active: baowenkuTabActive,
                onChange: toggleBaowenkuTab,
                purchaseActive: purchaseOpen,
              }}
              toolsTab={
                commonToolsLoaded && (commonToolsList?.length ?? 0) > 0
                  ? {
                      active: commonToolsActive,
                      onChange: toggleToolsTab,
                    }
                  : undefined
              }
              pinnedAccountsSlot={<PinnedAccountsStrip />}
            />
            <div className="flex min-h-0 flex-1">
              <div
                className={cn(
                  "flex shrink-0",
                  (baowenkuTabActive || purchaseOpen || commonToolsActive) &&
                    "hidden",
                  wallFullscreen && "hidden",
                )}
              >
                <RailNav
                  currentPage={currentPage}
                  onNavigate={handleRailNavigate}
                  cookieBotRunning={
                    Object.keys(cookieBotLiveSessions).length > 0
                  }
                />
              </div>
              <main
                className={cn(
                  "min-w-0 flex-1 flex-col overflow-hidden",
                  baowenkuTabActive || purchaseOpen || commonToolsActive
                    ? "hidden"
                    : tabAnimated
                      ? "flex bw-slide-in-left"
                      : "flex",
                )}
              >
                {currentPage === "profiles" && !isBwbrowserLogin && (
                  <div className="flex min-h-0 flex-1 flex-col px-3 pt-2.5">
                    <SynchronizerPanel
                      sessions={syncSessions}
                      onSessionChanged={applySession}
                    />
                    <ProfilesDataTable
                      isLoading={isLoading && profiles.length === 0}
                      showOnboardingEmptyState={profiles.length === 0}
                      profiles={filteredProfiles}
                      allProfiles={profiles}
                      infoDialogProfile={profileInfoDialog}
                      infoOpenMethod={profileInfoOpenMethod}
                      onInfoOpenMethodChange={setProfileInfoOpenMethod}
                      onInfoDialogProfileChange={setProfileInfoDialog}
                      onLaunchProfile={launchProfile}
                      onKillProfile={handleKillProfile}
                      onCloneProfile={handleCloneProfile}
                      onSetPassword={handleSetPassword}
                      onChangePassword={handleChangePassword}
                      onRemovePassword={handleRemovePassword}
                      onDeleteProfile={handleDeleteProfile}
                      onRenameProfile={handleRenameProfile}
                      onConfigureWayfern={handleConfigureWayfern}
                      onCopyCookiesToProfile={handleCopyCookiesToProfile}
                      onOpenCookieManagement={handleOpenCookieManagement}
                      runningProfiles={runningProfiles}
                      extensionGroups={extensionGroups}
                      isUpdating={isUpdating}
                      onDeleteSelectedProfiles={handleDeleteSelectedProfiles}
                      onAssignProfilesToGroup={handleAssignProfilesToGroup}
                      onAssignProfilesToProxy={handleAssignProfilesToProxy}
                      selectedGroupId={selectedGroupId}
                      selectedProfiles={selectedProfiles}
                      onSelectedProfilesChange={setSelectedProfiles}
                      onBulkDelete={handleBulkDelete}
                      onBulkGroupAssignment={handleBulkGroupAssignment}
                      onBulkProxyAssignment={handleBulkProxyAssignment}
                      onBulkProxyDistribution={handleBulkProxyDistribution}
                      onBulkCopyCookies={handleBulkCopyCookies}
                      onBulkRun={handleBulkRun}
                      onBulkStop={handleBulkStop}
                      bulkActionsUnlocked={automationUnlocked}
                      onBulkExtensionGroupAssignment={
                        handleBulkExtensionGroupAssignment
                      }
                      onAssignExtensionGroup={handleAssignExtensionGroup}
                      onOpenProfileSyncDialog={handleOpenProfileSyncDialog}
                      onToggleProfileSync={handleToggleProfileSync}
                      crossOsUnlocked={crossOsUnlocked}
                      syncUnlocked={syncUnlocked}
                      getProfileSyncInfo={getProfileSyncInfo}
                      onLaunchWithSync={(profile) => {
                        setSyncLeaderProfile(profile);
                      }}
                      onCreateProfile={() => {
                        setCreateProfileDialogOpen(true);
                      }}
                      onImportProfiles={() => {
                        handleRailNavigate("import");
                      }}
                    />
                  </div>
                )}

                {/* Bwbrowser 环境管理 - 嵌入式页面 */}
                {currentPage === "profiles" && isBwbrowserLogin && (
                  <div className="flex min-h-0 flex-1 flex-col">
                    <BwbrowserEnvManagementDialog
                      isOpen={true}
                      onClose={() => {}}
                      embedded={true}
                    />
                  </div>
                )}

                {currentPage === "shortcuts" && (
                  <div className="flex min-h-0 flex-1 flex-col">
                    <ShortcutsPage groupTargets={orderedGroupTargets} />
                  </div>
                )}

                {/* Bwbrowser 云端账号 - 嵌入式页面 */}
                {currentPage === "cloudAccounts" && isBwbrowserLogin && (
                  <div className="flex min-h-0 flex-1 flex-col">
                    <BwbrowserCloudAccountsDialog
                      isOpen={true}
                      onClose={() => setCurrentPage("profiles")}
                      embedded={true}
                      onNavigateToEnvManagement={() =>
                        setCurrentPage("profiles")
                      }
                    />
                  </div>
                )}

                {/* 用户管理 - 嵌入式页面 */}
                {currentPage === "userManagement" && isBwbrowserLogin && (
                  <div className="flex min-h-0 flex-1 flex-col">
                    <UserManagementPage />
                  </div>
                )}

                {/* 远程管理（控制端）- 嵌入式页面 */}
                {currentPage === "remoteManagement" && isBwbrowserLogin && (
                  <div className="flex min-h-0 flex-1 flex-col">
                    <RemoteManagementPage />
                  </div>
                )}

                {/* 视频下载 - 嵌入式页面（内容超长时右侧滚动条） */}
                {currentPage === "videoDownload" && isBwbrowserLogin && (
                  <div className="flex min-h-0 flex-1 flex-col overflow-y-auto">
                    <VideoDownloadPage
                      open={true}
                      onOpenChange={() => {}}
                      embedded={true}
                      onNavigateAiRewrite={() => setCurrentPage("aiRewrite")}
                    />
                  </div>
                )}

                {/* 音频处理 - 嵌入式页面（始终挂载以保留状态，切走时用 CSS 隐藏） */}
                {isBwbrowserLogin && (
                  <div
                    className={
                      currentPage === "audioProcessor"
                        ? "flex min-h-0 flex-1 flex-col overflow-y-auto"
                        : "hidden"
                    }
                  >
                    <AudioSilenceRemover />
                  </div>
                )}

                {/* 视频匹配 - 嵌入式页面（始终挂载以保留状态） */}
                {isBwbrowserLogin && (
                  <div
                    className={
                      currentPage === "videoMatcher"
                        ? "flex min-h-0 flex-1 flex-col"
                        : "hidden"
                    }
                  >
                    <VideoToolsPage />
                  </div>
                )}

                {/* 豆包视频 - 嵌入式页面 */}
                {currentPage === "doubaoVideo" && isBwbrowserLogin && (
                  <div className="flex min-h-0 flex-1 flex-col">
                    <DoubaoVideoPage />
                  </div>
                )}

                {/* AI 洗稿 - 嵌入式页面 */}
                {currentPage === "aiRewrite" && isBwbrowserLogin && (
                  <div className="flex min-h-0 flex-1 flex-col">
                    <AiRewritePage
                      open={true}
                      onOpenChange={() => {}}
                      embedded={true}
                    />
                  </div>
                )}

                {/* Bwbrowser 代理中心 - 嵌入式页面 */}
                {currentPage === "proxies" && isBwbrowserLogin && (
                  <div className="flex min-h-0 flex-1 flex-col">
                    <BwbrowserProxyManagementDialog
                      isOpen={true}
                      onClose={() => setCurrentPage("profiles")}
                      embedded={true}
                    />
                  </div>
                )}

                {settingsDialogOpen && (
                  <SettingsDialog
                    isOpen={settingsDialogOpen}
                    onClose={() => {
                      setSettingsDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                    onIntegrationsOpen={() => {
                      setSettingsDialogOpen(false);
                      setIntegrationsDialogOpen(true);
                      setCurrentPage("integrations");
                    }}
                    onOpenMore={(target) => {
                      // tips and about are overlays rather than pages, so they
                      // open over Settings instead of navigating away from it.
                      if (target === "tips") {
                        openTips();
                        return;
                      }
                      if (target === "about") {
                        setAboutDialogOpen(true);
                        return;
                      }
                      handleRailNavigate(target);
                    }}
                    subPage={currentPage === "settings"}
                    initialSection={settingsInitialSection}
                    onOpenSignIn={() => {
                      setSettingsDialogOpen(false);
                      setCurrentPage("profiles");
                      setBwbrowserLoginDialogOpen(true);
                    }}
                  />
                )}

                {integrationsDialogOpen && (
                  <IntegrationsDialog
                    isOpen={integrationsDialogOpen}
                    onClose={() => {
                      setIntegrationsDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                    subPage={currentPage === "integrations"}
                    initialTab={integrationsInitialTab}
                  />
                )}

                {proxyManagementDialogOpen && (
                  <ProxyManagementDialog
                    isOpen={proxyManagementDialogOpen}
                    onClose={() => {
                      setProxyManagementDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                    subPage={
                      currentPage === "proxies" || currentPage === "vpns"
                    }
                    initialTab={proxyManagementInitialTab}
                  />
                )}

                {bwbrowserProxyDialogOpen && (
                  <BwbrowserProxyManagementDialog
                    isOpen={bwbrowserProxyDialogOpen}
                    onClose={() => {
                      setBwbrowserProxyDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                  />
                )}

                {bwbrowserEnvDialogOpen && (
                  <BwbrowserEnvManagementDialog
                    isOpen={bwbrowserEnvDialogOpen}
                    onClose={() => {
                      setBwbrowserEnvDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                  />
                )}

                {bwbrowserCloudAccountsDialogOpen && (
                  <BwbrowserCloudAccountsDialog
                    isOpen={bwbrowserCloudAccountsDialogOpen}
                    onClose={() => {
                      setBwbrowserCloudAccountsDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                  />
                )}

                {groupManagementDialogOpen && (
                  <GroupManagementDialog
                    isOpen={groupManagementDialogOpen}
                    onClose={() => {
                      setGroupManagementDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                    onGroupManagementComplete={handleGroupManagementComplete}
                    subPage={currentPage === "groups"}
                  />
                )}

                {extensionManagementDialogOpen && (
                  <ExtensionManagementDialog
                    isOpen={extensionManagementDialogOpen}
                    onClose={() => {
                      setExtensionManagementDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                    limitedMode={false}
                    subPage={currentPage === "extensions"}
                  />
                )}

                {importProfileDialogOpen && (
                  <ImportProfileDialog
                    isOpen={importProfileDialogOpen}
                    onClose={() => {
                      setImportProfileDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                    crossOsUnlocked={crossOsUnlocked}
                    subPage={currentPage === "import"}
                  />
                )}

                {cookieBotDialogOpen && (
                  <CookieBotPage
                    isOpen={cookieBotDialogOpen}
                    onClose={() => {
                      setCookieBotDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                    subPage={currentPage === "cookieBot"}
                    initialTab={cookieBotInitialTab}
                    profiles={profiles}
                    cloudUser={cloudUser}
                    onOpenProfileSync={handleOpenProfileSyncDialog}
                    onAssignProxy={handleAssignProfilesToProxy}
                  />
                )}

                {agentDialogOpen && (
                  <AgentPage
                    isOpen={agentDialogOpen}
                    onClose={() => {
                      setAgentDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                    subPage={currentPage === "agent"}
                    initialTab={agentInitialTab}
                    profiles={profiles}
                    cloudUser={cloudUser}
                  />
                )}

                {accountDialogOpen && (
                  <AccountPage
                    isOpen={accountDialogOpen}
                    onClose={() => {
                      setAccountDialogOpen(false);
                      setCurrentPage("profiles");
                    }}
                    subPage={currentPage === "account"}
                    onOpenSignIn={() => {
                      setAccountDialogOpen(false);
                      setCurrentPage("profiles");
                      setBwbrowserLoginDialogOpen(true);
                    }}
                  />
                )}

                {trashPageOpen && (
                  <TrashPage
                    isOpen={trashPageOpen}
                    onClose={() => {
                      setTrashPageOpen(false);
                      setCurrentPage("profiles");
                    }}
                    subPage={currentPage === "trash"}
                  />
                )}
              </main>

              {/* 爆文库全页视图：TAB 激活时整个内容区变成网页。
                  iframe 挂载后不再卸载（切走仅 CSS 隐藏）——网页会话/滚动位置持久。
                  重新登录：已激活时再点一次 TAB 即重新拉取 auto_login URL。 */}
              <div
                className={cn(
                  "min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-background",
                  baowenkuTabActive && !purchaseOpen && !commonToolsActive
                    ? tabAnimated
                      ? "flex bw-slide-in-right"
                      : "flex"
                    : "hidden",
                )}
              >
                <div className="min-h-0 flex-1">
                  {baowenkuUrl ? (
                    <iframe
                      key={baowenkuUrl}
                      src={baowenkuUrl}
                      title="爆文库"
                      className="h-full w-full border-0"
                    />
                  ) : (
                    <div className="flex h-full items-center justify-center text-sm text-muted-foreground">
                      {baowenkuLoading ? "正在打开爆文库..." : ""}
                    </div>
                  )}
                </div>
              </div>

              {/* 工具库全页视图（2026-12-13）：标题栏「工具库」TAB 切换，
                  页面内嵌展示（不弹窗），公司可见工具批量下载安装。
                  下载并发进行（每行独立进度条），安装由后端串行执行。 */}
              <div
                className={cn(
                  "min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-background",
                  commonToolsActive ? "flex" : "hidden",
                )}
              >
                <CommonToolsPage
                  onNavigateBack={() => setCommonToolsActive(false)}
                  companyId={commonToolsCompanyId}
                />
              </div>

              {/* 购买会员面板（2026-12-02）：标题栏「购买会员」按钮触发，
                  内嵌 PHP 服务器套餐充值页（auto_login 自动登录）。带顶栏：标题
                  + 关闭按钮；关闭回到工作台（购买页无内页导航，无需互斥 TAB，
                  与爆文库切换时由状态互斥处理）。 */}
              <div
                className={cn(
                  "min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-background",
                  purchaseOpen ? "flex" : "hidden",
                )}
              >
                <div className="flex h-10 shrink-0 items-center justify-between border-b border-border bg-card px-4">
                  <span className="text-sm font-semibold text-card-foreground">
                    购买会员
                  </span>
                  <button
                    type="button"
                    onClick={closePurchase}
                    className="flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
                    aria-label="关闭购买会员"
                  >
                    <svg
                      width="10"
                      height="10"
                      viewBox="0 0 10 10"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="1.2"
                      role="img"
                      aria-label="关闭"
                    >
                      <line x1="1" y1="1" x2="9" y2="9" />
                      <line x1="9" y1="1" x2="1" y2="9" />
                    </svg>
                  </button>
                </div>
                <div className="min-h-0 flex-1">
                  {purchaseUrl ? (
                    <iframe
                      key={purchaseUrl}
                      src={purchaseUrl}
                      title="购买会员"
                      className="h-full w-full border-0"
                    />
                  ) : (
                    <div className="flex h-full items-center justify-center text-sm text-muted-foreground">
                      正在打开购买会员...
                    </div>
                  )}
                </div>
              </div>
            </div>

            <CreateProfileDialog
              isOpen={createProfileDialogOpen}
              onClose={() => {
                setCreateProfileDialogOpen(false);
              }}
              onCreateProfile={handleCreateProfile}
              selectedGroupId={selectedGroupId}
              crossOsUnlocked={crossOsUnlocked}
            />

            <CommandPalette
              open={commandPaletteOpen}
              onOpenChange={setCommandPaletteOpen}
              onAction={runShortcut}
              groupTargets={orderedGroupTargets}
              onSelectGroup={(id) => {
                handleRailNavigate("profiles");
                handleSelectGroup(id);
              }}
              profiles={profiles}
              runningProfileIds={runningProfiles}
              onLaunchProfile={(profile) => {
                void launchProfile(profile);
              }}
              onKillProfile={(profile) => {
                void handleKillProfile(profile);
              }}
              onShowProfileInfo={(profile) => {
                handleRailNavigate("profiles");
                setProfileInfoOpenMethod("keyboard");
                setProfileInfoDialog(profile);
              }}
              onCreateProfile={() => {
                setCreateProfileDialogOpen(true);
              }}
              onOpenAbout={() => {
                setAboutDialogOpen(true);
              }}
            />

            <AboutDialog
              isOpen={aboutDialogOpen}
              onClose={() => {
                setAboutDialogOpen(false);
              }}
            />

            {/* 登录公告弹窗：权限组「登录提示」驱动 */}
            <LoginPromptDialog
              open={loginPromptOpen}
              text={loginPromptText}
              version={loginPromptVersion}
              onClose={() => setLoginPromptOpen(false)}
            />

            <Dialog
              open={importChromePickOpen}
              onOpenChange={setImportChromePickOpen}
            >
              <DialogContent className="max-w-md">
                <DialogHeader>
                  <DialogTitle>选择要导入登录数据的账号环境</DialogTitle>
                </DialogHeader>
                <div className="flex flex-col gap-2">
                  {profiles.map((p) => (
                    <button
                      key={p.id}
                      type="button"
                      className="flex w-full items-center justify-between gap-2 rounded-md border border-border bg-background px-3 py-2.5 text-left text-sm transition-colors hover:bg-accent"
                      onClick={() => {
                        setImportChromePickOpen(false);
                        void doImportChrome(p.id);
                      }}
                    >
                      <span className="truncate">{p.name}</span>
                      <span className="shrink-0 text-xs text-muted-foreground">
                        导入此账号
                      </span>
                    </button>
                  ))}
                  {profiles.length === 0 && (
                    <p className="px-2 text-sm text-muted-foreground">
                      没有可用的环境，请先登录 VPS 账号。
                    </p>
                  )}
                </div>
              </DialogContent>
            </Dialog>

            <PreLaunchGateDialog
              isOpen={gateState !== null}
              profileName={gateState?.req.profile.name ?? ""}
              profileId={gateState?.req.profile.id ?? ""}
              requestId={gateState?.id ?? 0}
              findings={gateState?.req.findings ?? null}
              remainingCount={gateState?.remaining ?? 0}
              onResult={settleGate}
            />

            {pendingUrls.map((pendingUrl) => (
              <ProfileSelectorDialog
                key={pendingUrl.id}
                isOpen={true}
                onClose={() => {
                  setPendingUrls((prev) =>
                    prev.filter((u) => u.id !== pendingUrl.id),
                  );
                }}
                url={pendingUrl.url}
                isUpdating={isUpdating}
                runningProfiles={runningProfiles}
              />
            ))}

            <PermissionDialog
              isOpen={permissionDialogOpen}
              onClose={() => {
                setPermissionDialogOpen(false);
              }}
              permissionType={currentPermissionType}
              onPermissionGranted={checkNextPermission}
            />

            <WelcomeDialog
              isOpen={welcomeOpen}
              needsSetup={profiles.length === 0}
              onComplete={handleWelcomeComplete}
            />
            <ThankYouDialog
              isOpen={thankYouOpen}
              onClose={() => setThankYouOpen(false)}
            />
            <TipsDialog
              key={tipsFlow.dialog.session}
              open={tipsFlow.dialog.open}
              mode={tipsFlow.dialog.mode}
              tips={tipsFlow.tips}
              seen={tipsFlow.seen}
              initialTipId={tipsFlow.dialog.initialTipId}
              auto={tipsFlow.dialog.auto}
              autoShow={tipsFlow.autoShow}
              onOpenChange={(open) => {
                if (!open) closeTips();
              }}
              onTipShown={tipsFlow.markSeen}
              onAutoShowChange={(enabled) => void tipsFlow.setAutoShow(enabled)}
              onAction={runTipAction}
            />

            <CloneProfileDialog
              isOpen={!!cloneProfile}
              onClose={() => {
                setCloneProfile(null);
              }}
              profile={cloneProfile}
            />

            <ProfilePasswordDialog
              isOpen={!!passwordDialogProfile}
              onClose={() => {
                pendingLaunchAfterUnlockRef.current = null;
                setPasswordDialogProfile(null);
              }}
              profile={passwordDialogProfile}
              mode={passwordDialogMode}
              onSuccess={(p) => {
                // Resume pending launch after unlock.
                if (
                  passwordDialogMode === "unlock" &&
                  pendingLaunchAfterUnlockRef.current?.id === p.id
                ) {
                  const target = pendingLaunchAfterUnlockRef.current;
                  pendingLaunchAfterUnlockRef.current = null;
                  void launchProfile(target);
                }
                // On set/change/remove, the profile's encryption state changed.
                // Push that state to the sync server immediately so other devices
                // see the new envelope before they next pull. Skip if the profile
                // is currently running — its files would be in flux.
                if (
                  (passwordDialogMode === "set" ||
                    passwordDialogMode === "change" ||
                    passwordDialogMode === "remove") &&
                  !runningProfiles.has(p.id) &&
                  p.sync_mode !== "Disabled"
                ) {
                  void invoke("request_profile_sync", {
                    profileId: p.id,
                  }).catch((err: unknown) => {
                    console.error("post-password sync failed", err);
                  });
                }
              }}
            />

            <WayfernConfigDialog
              isOpen={wayfernConfigDialogOpen}
              onClose={() => {
                setWayfernConfigDialogOpen(false);
              }}
              profile={currentProfileForWayfernConfig}
              onSave={handleSaveWayfernConfig}
              isRunning={
                currentProfileForWayfernConfig
                  ? runningProfiles.has(currentProfileForWayfernConfig.id)
                  : false
              }
              crossOsUnlocked={crossOsUnlocked}
            />

            <GroupAssignmentDialog
              isOpen={groupAssignmentDialogOpen}
              onClose={() => {
                setGroupAssignmentDialogOpen(false);
              }}
              selectedProfiles={selectedProfilesForGroup}
              onAssignmentComplete={handleGroupAssignmentComplete}
              profiles={profiles}
            />

            <ExtensionGroupAssignmentDialog
              isOpen={extensionGroupAssignmentDialogOpen}
              onClose={() => {
                setExtensionGroupAssignmentDialogOpen(false);
              }}
              selectedProfiles={selectedProfilesForExtensionGroup}
              onAssignmentComplete={handleExtensionGroupAssignmentComplete}
              profiles={profiles}
            />

            <ProxyAssignmentDialog
              isOpen={proxyAssignmentDialogOpen}
              onClose={() => {
                setProxyAssignmentDialogOpen(false);
              }}
              selectedProfiles={selectedProfilesForProxy}
              onAssignmentComplete={handleProxyAssignmentComplete}
              profiles={profiles}
              storedProxies={storedProxies}
              vpnConfigs={vpnConfigs}
            />

            <ProxyDistributionDialog
              isOpen={proxyDistributionDialogOpen}
              onClose={() => {
                setProxyDistributionDialogOpen(false);
              }}
              selectedProfiles={selectedProfilesForDistribution}
              profiles={profiles}
              storedProxies={storedProxies}
              onDistributionComplete={() => {
                // useProfileEvents refreshes the table; only the selection needs
                // clearing, and only once the assignments actually landed.
                setSelectedProfiles([]);
              }}
            />

            <CookieCopyDialog
              isOpen={cookieCopyDialogOpen}
              onClose={() => {
                setCookieCopyDialogOpen(false);
                setSelectedProfilesForCookies([]);
              }}
              selectedProfiles={selectedProfilesForCookies}
              profiles={profiles}
              runningProfiles={runningProfiles}
              onCopyComplete={() => {
                setSelectedProfilesForCookies([]);
              }}
            />

            <CookieManagementDialog
              isOpen={cookieManagementDialogOpen}
              onClose={() => {
                setCookieManagementDialogOpen(false);
                setCurrentProfileForCookieManagement(null);
              }}
              profile={currentProfileForCookieManagement}
            />

            <DeleteConfirmationDialog
              isOpen={pendingBulkAction !== null}
              onClose={() => {
                setPendingBulkAction(null);
              }}
              onConfirm={() => {
                if (!pendingBulkAction) return;
                if (pendingBulkAction.action === "run") {
                  void executeBulkRun(pendingBulkAction.profiles);
                } else {
                  void executeBulkStop(pendingBulkAction.profiles);
                }
              }}
              title={
                pendingBulkAction?.action === "stop"
                  ? t("profiles.bulkStop.confirmTitle", {
                      count: pendingBulkAction?.profiles.length ?? 0,
                    })
                  : t("profiles.bulkRun.confirmTitle", {
                      count: pendingBulkAction?.profiles.length ?? 0,
                    })
              }
              description={
                pendingBulkAction?.action === "stop"
                  ? t("profiles.bulkStop.confirmDescription", {
                      count: pendingBulkAction?.profiles.length ?? 0,
                    })
                  : t("profiles.bulkRun.confirmDescription", {
                      count: pendingBulkAction?.profiles.length ?? 0,
                    })
              }
              confirmButtonText={
                pendingBulkAction?.action === "stop"
                  ? t("profiles.bulkStop.confirmButton", {
                      count: pendingBulkAction?.profiles.length ?? 0,
                    })
                  : t("profiles.bulkRun.confirmButton", {
                      count: pendingBulkAction?.profiles.length ?? 0,
                    })
              }
              confirmButtonVariant="default"
              isLoading={isBulkActing}
            />
            <DeleteConfirmationDialog
              isOpen={showBulkDeleteConfirmation}
              onClose={() => {
                setShowBulkDeleteConfirmation(false);
              }}
              onConfirm={confirmBulkDelete}
              title={t("profiles.bulkDelete.title")}
              description={t("profiles.bulkDelete.description", {
                count: selectedProfiles.length,
              })}
              confirmButtonText={t("profiles.bulkDelete.confirmButton", {
                count: selectedProfiles.length,
              })}
              isLoading={isBulkDeleting}
              profileIds={selectedProfiles}
              profiles={profiles.map((p) => ({ id: p.id, name: p.name }))}
            />

            <SyncConfigDialog
              isOpen={syncConfigDialogOpen}
              onClose={(_loginOccurred) => {
                setSyncConfigDialogOpen(false);
                void checkSelfHostedSync();
              }}
              onLoginStarted={() => {
                // Hand the verify step off to its own dialog. We close this one
                // first so the verify dialog isn't stacked on top of it (and
                // can't end up stacked on top of the profile selector either).
                setSyncConfigDialogOpen(false);
                setBwbrowserLoginDialogOpen(true);
              }}
            />

            <SyncAllDialog
              isOpen={syncAllDialogOpen}
              onClose={() => {
                setSyncAllDialogOpen(false);
              }}
            />

            <ProfileSyncDialog
              isOpen={profileSyncDialogOpen}
              onClose={() => {
                setProfileSyncDialogOpen(false);
                setCurrentProfileForSync(null);
              }}
              profile={currentProfileForSync}
              onSyncConfigOpen={() => {
                setSyncConfigDialogOpen(true);
              }}
            />

            {/* Wayfern Terms and Conditions Dialog - shown if terms not accepted */}
            <WayfernTermsDialog
              isOpen={!termsLoading && termsAccepted === false}
              onAccepted={checkTerms}
            />

            <WindowResizeWarningDialog
              isOpen={windowResizeWarningOpen}
              onResult={(proceed) => {
                setWindowResizeWarningOpen(false);
                windowResizeWarningResolver.current?.(proceed);
                windowResizeWarningResolver.current = null;
              }}
            />

            <SyncFollowerDialog
              isOpen={syncLeaderProfile !== null}
              onClose={() => {
                setSyncLeaderProfile(null);
              }}
              leaderProfile={syncLeaderProfile}
              allProfiles={profiles}
              runningProfiles={runningProfiles}
            />
          </div>
        </ProfileGroupDragProvider>
      ) : (
        /* 未登录时的占位背景 */
        <div className="flex h-dvh items-center justify-center bg-gradient-to-br from-slate-900 via-slate-800 to-slate-900">
          <div className="text-center">
            <div className="mx-auto mb-6 flex size-16 items-center justify-center rounded-2xl bg-white/10 backdrop-blur">
              <svg
                className="size-8 text-white"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                role="img"
                aria-label="BW Browser logo"
              >
                <title>BW Browser logo</title>
                <path d="M12 2L2 7l10 5 10-5-10-5z" />
                <path d="M2 17l10 5 10-5" />
                <path d="M2 12l10 5 10-5" />
              </svg>
            </div>
            <h1 className="text-xl font-semibold text-white">BW Browser</h1>
            <p className="mt-2 text-sm text-slate-400">请登录以继续使用</p>
          </div>
        </div>
      )}
    </>
  );
}
