"use client";

import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  LuArrowLeft,
  LuLoader,
  LuLock,
  LuMaximize2,
  LuMinimize,
  LuMinimize2,
  LuUser,
  LuX,
} from "react-icons/lu";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useBwbrowserAuth } from "@/hooks/use-bwbrowser-auth";
import { CLOUD_ROOT } from "@/lib/cloud-config";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import { cn } from "@/lib/utils";

interface BwbrowserLoginDialogProps {
  isOpen: boolean;
  onClose: (loginOccurred?: boolean) => void;
  hideCloseButton?: boolean;
}

const REMEMBER_KEY = "bwbrowser_remember_credentials";
const AUTO_LOGIN_KEY = "bwbrowser_auto_login";
const AUTO_LOGIN_COUNTDOWN = 3;
// 程序内注册：直接复用 VPS 网页登录页 login.php 自带的注册 tab（embed=1 内嵌模式
// 只显示注册面板），注册走 auth_endpoint.php?action=register，写入的 users 表即
// 客户端登录认证同一张表，注册完即可登录。注册成功后页面通过 postMessage 回传
// 凭据，前端切到成功卡片并在倒计时后自动填入账号密码登录。
const REGISTER_URL = `${CLOUD_ROOT}/tk/login.php?embed=1`;
const REGISTER_AUTO_LOGIN_COUNTDOWN = 5;

/** 注册成功后由注册页 postMessage 回传的凭据 */
interface RegisterSuccessInfo {
  username: string;
  password: string;
  companyCode: string;
}

function getRememberedCredentials(): {
  username: string;
  password: string;
} | null {
  try {
    const raw = localStorage.getItem(REMEMBER_KEY);
    if (raw) return JSON.parse(raw);
  } catch {
    /* ignore */
  }
  return null;
}

function saveRememberedCredentials(username: string, password: string) {
  try {
    localStorage.setItem(REMEMBER_KEY, JSON.stringify({ username, password }));
  } catch {
    /* ignore */
  }
}

function clearRememberedCredentials() {
  try {
    localStorage.removeItem(REMEMBER_KEY);
  } catch {
    /* ignore */
  }
}

function getAutoLoginSetting(): boolean {
  try {
    return localStorage.getItem(AUTO_LOGIN_KEY) === "1";
  } catch {
    return false;
  }
}

function saveAutoLoginSetting(value: boolean) {
  try {
    localStorage.setItem(AUTO_LOGIN_KEY, value ? "1" : "0");
  } catch {
    /* ignore */
  }
}

export function BwbrowserLoginDialog({
  isOpen,
  onClose,
  hideCloseButton = false,
}: BwbrowserLoginDialogProps) {
  const { login, isLoggedIn } = useBwbrowserAuth();
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [isLoggingIn, setIsLoggingIn] = useState(false);
  const [remember, setRemember] = useState(true);
  const [autoLogin, setAutoLogin] = useState(false);
  const [countdown, setCountdown] = useState<number | null>(null);
  const [isMaximized, setIsMaximized] = useState(false);
  // 程序内注册：view 切换 登录表单 / 注册页（iframe）/ 注册成功卡片
  const [view, setView] = useState<"login" | "register" | "register-done">(
    "login",
  );
  const [registerInfo, setRegisterInfo] = useState<RegisterSuccessInfo | null>(
    null,
  );
  const [registerCountdown, setRegisterCountdown] = useState<number | null>(
    null,
  );
  const autoLoginStartedRef = useRef(false);
  const countdownTimerRef = useRef<number | null>(null);
  const registerTimerRef = useRef<number | null>(null);
  const isLoggingInRef = useRef(isLoggingIn);
  isLoggingInRef.current = isLoggingIn;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const clearCountdown = useCallback(() => {
    if (countdownTimerRef.current !== null) {
      clearInterval(countdownTimerRef.current);
      countdownTimerRef.current = null;
    }
    setCountdown(null);
  }, []);

  const clearRegisterCountdown = useCallback(() => {
    if (registerTimerRef.current !== null) {
      clearInterval(registerTimerRef.current);
      registerTimerRef.current = null;
    }
    setRegisterCountdown(null);
  }, []);

  // 注册成功后的自动登录倒计时（独立于登录页的自动登录倒计时，避免视图抢占）
  const startRegisterAutoLogin = useCallback(
    (info: RegisterSuccessInfo) => {
      clearRegisterCountdown();
      setRegisterCountdown(REGISTER_AUTO_LOGIN_COUNTDOWN);
      let remaining = REGISTER_AUTO_LOGIN_COUNTDOWN;
      registerTimerRef.current = window.setInterval(() => {
        remaining -= 1;
        if (remaining <= 0) {
          clearRegisterCountdown();
          void doLoginRef.current(info.username, info.password, {
            remember: true,
            autoLogin: false,
          });
        } else {
          setRegisterCountdown(remaining);
        }
      }, 1000);
    },
    [clearRegisterCountdown],
  );

  // 监听注册页（iframe）的注册成功消息
  useEffect(() => {
    if (!isOpen) return;
    const handler = (event: MessageEvent) => {
      const data = event.data as
        | {
            type?: string;
            username?: unknown;
            password?: unknown;
            company_code?: unknown;
          }
        | undefined;
      if (data?.type !== "bw-register-success") return;
      const info: RegisterSuccessInfo = {
        username: String(data.username ?? "").trim(),
        password: String(data.password ?? ""),
        companyCode: String(data.company_code ?? "").trim(),
      };
      if (!info.username || !info.password) return;
      setRegisterInfo(info);
      setView("register-done");
      startRegisterAutoLogin(info);
    };
    window.addEventListener("message", handler);
    return () => window.removeEventListener("message", handler);
  }, [isOpen, startRegisterAutoLogin]);

  const doLogin = async (
    user: string,
    pass: string,
    opts?: { remember?: boolean; autoLogin?: boolean },
  ) => {
    if (isLoggingIn) return;
    clearCountdown();
    setIsLoggingIn(true);
    const shouldRemember = opts?.remember ?? remember;
    const shouldAutoLogin = opts?.autoLogin ?? autoLogin;
    try {
      await login(user, pass);
      if (shouldRemember) {
        saveRememberedCredentials(user, pass);
      } else {
        clearRememberedCredentials();
      }
      if (shouldAutoLogin && shouldRemember) {
        saveAutoLoginSetting(true);
      } else {
        saveAutoLoginSetting(false);
      }
      showSuccessToast("登录成功");
      try {
        await getCurrentWindow().maximize();
      } catch (e) {
        console.error("Failed to maximize window:", e);
      }
      onCloseRef.current(true);
    } catch (error) {
      console.error("Bwbrowser login failed:", error);
      showErrorToast(String(error));
    } finally {
      setIsLoggingIn(false);
    }
  };

  const doLoginRef = useRef(doLogin);
  doLoginRef.current = doLogin;

  const handleLogin = async () => {
    const trimmedUser = username.trim();
    const trimmedPass = password.trim();
    if (!trimmedUser || !trimmedPass) return;
    await doLogin(trimmedUser, trimmedPass);
  };

  const handleCancelAutoLogin = () => {
    clearCountdown();
    autoLoginStartedRef.current = false;
  };

  const handleRegisterLoginNow = () => {
    if (!registerInfo || isLoggingIn) return;
    clearRegisterCountdown();
    void doLoginRef.current(registerInfo.username, registerInfo.password, {
      remember: true,
      autoLogin: false,
    });
  };

  const handleQuitApp = useCallback(async () => {
    try {
      await invoke("confirm_quit");
    } catch (e) {
      console.error("Failed to quit app:", e);
    }
  }, []);

  useEffect(() => {
    if (!isOpen) {
      autoLoginStartedRef.current = false;
      clearCountdown();
      clearRegisterCountdown();
      setView("login");
      setRegisterInfo(null);
      return;
    }
    if (autoLoginStartedRef.current) return;

    const remembered = getRememberedCredentials();
    const shouldAutoLogin = getAutoLoginSetting();
    setAutoLogin(shouldAutoLogin);

    if (remembered?.username && remembered.password) {
      setUsername(remembered.username);
      setPassword(remembered.password);
      setRemember(true);

      if (shouldAutoLogin && !isLoggingInRef.current) {
        autoLoginStartedRef.current = true;
        setCountdown(AUTO_LOGIN_COUNTDOWN);

        let remaining = AUTO_LOGIN_COUNTDOWN;
        countdownTimerRef.current = window.setInterval(() => {
          remaining -= 1;
          if (remaining <= 0) {
            clearCountdown();
            if (isLoggedIn) {
              onCloseRef.current(true);
            } else {
              void doLoginRef.current(
                remembered.username,
                remembered.password,
                {
                  remember: true,
                  autoLogin: true,
                },
              );
            }
          } else {
            setCountdown(remaining);
          }
        }, 1000);
      }
    } else {
      setRemember(false);
    }

    return () => {
      clearCountdown();
    };
  }, [isOpen, isLoggedIn, clearCountdown, clearRegisterCountdown]);

  useEffect(() => {
    return () => {
      clearCountdown();
      clearRegisterCountdown();
    };
  }, [clearCountdown, clearRegisterCountdown]);

  useEffect(() => {
    if (!isOpen) return;
    const win = getCurrentWindow();
    win
      .isMaximized()
      .then(setIsMaximized)
      .catch(() => {});
    const unlisten = win.onResized(() => {
      win
        .isMaximized()
        .then(setIsMaximized)
        .catch(() => {});
    });
    return () => {
      unlisten.then((fn) => fn()).catch(() => {});
    };
  }, [isOpen]);

  const handleMinimize = useCallback(async () => {
    try {
      await getCurrentWindow().minimize();
    } catch (e) {
      console.error("Failed to minimize window:", e);
    }
  }, []);

  const handleToggleMaximize = useCallback(async () => {
    try {
      await getCurrentWindow().toggleMaximize();
    } catch (e) {
      console.error("Failed to toggle maximize:", e);
    }
  }, []);

  if (!isOpen) return null;

  const isAutoLoginMode = countdown !== null && !isLoggingIn;

  return (
    <div className="fixed inset-0 z-9999 flex flex-col bg-background">
      <div
        role="group"
        data-tauri-drag-region
        onDoubleClick={() => void handleToggleMaximize()}
        className="h-10 w-full shrink-0 flex items-center justify-end px-3 select-none"
      >
        <div className="absolute top-3 right-3 flex items-center gap-1">
          <button
            type="button"
            onClick={() => void handleMinimize()}
            className="cursor-pointer rounded-md p-2 text-muted-foreground hover:bg-muted hover:text-foreground transition-colors"
            title="最小化"
          >
            <LuMinimize className="w-4 h-4" />
          </button>
          <button
            type="button"
            onClick={() => void handleToggleMaximize()}
            className="cursor-pointer rounded-md p-2 text-muted-foreground hover:bg-muted hover:text-foreground transition-colors"
            title={isMaximized ? "还原" : "最大化"}
          >
            {isMaximized ? (
              <LuMinimize2 className="w-4 h-4" />
            ) : (
              <LuMaximize2 className="w-4 h-4" />
            )}
          </button>
          {!hideCloseButton && (
            <button
              type="button"
              onClick={() => void handleQuitApp()}
              className="cursor-pointer rounded-md p-2 text-muted-foreground hover:bg-destructive hover:text-destructive-foreground transition-colors"
              title="退出程序"
            >
              <LuX className="w-4 h-4" />
              <span className="sr-only">退出程序</span>
            </button>
          )}
        </div>
      </div>

      <div className="flex-1 flex flex-col overflow-hidden">
        {view === "register" ? (
          <div className="flex-1 flex flex-col">
            <div className="flex items-center gap-3 px-4 py-2 shrink-0">
              <button
                type="button"
                onClick={() => setView("login")}
                className="flex items-center gap-1 px-3 py-1.5 text-sm text-muted-foreground rounded-md hover:bg-muted hover:text-foreground transition-colors cursor-pointer"
              >
                <LuArrowLeft className="w-4 h-4" />
                返回登录
              </button>
              <span className="text-sm font-medium text-foreground">
                注册新账号
              </span>
            </div>
            <iframe
              src={REGISTER_URL}
              title="注册"
              className="flex-1 w-full border-0 bg-white"
            />
          </div>
        ) : (
          <div className="flex-1 flex items-center justify-center overflow-auto">
            {isAutoLoginMode ? (
              <div className="flex flex-col items-center justify-center px-8 py-16 min-h-[420px]">
                {/* biome-ignore lint/performance/noImgElement: Tauri static logo, next/image optimization unavailable */}
                <img
                  src="/logo.png"
                  alt="BwBrowser"
                  className="w-16 h-16 rounded-2xl mb-6 shadow-lg"
                />

                <h1 className="text-2xl font-bold text-foreground mb-2">
                  BwBrowser
                </h1>

                <p className="text-sm text-muted-foreground mb-8">
                  欢迎回来，{username}
                </p>

                <div className="flex items-center gap-2 mb-8">
                  <LuLoader className="w-4 h-4 text-primary animate-spin" />
                  <span className="text-sm text-primary font-medium">
                    {countdown} 秒后自动登录
                  </span>
                </div>

                <button
                  type="button"
                  onClick={handleCancelAutoLogin}
                  className="px-6 py-2 text-sm text-muted-foreground border border-border rounded-lg hover:bg-muted hover:text-foreground transition-colors"
                >
                  取消自动登录
                </button>
              </div>
            ) : view === "register-done" ? (
              <div className="flex flex-col items-center px-8 pt-12 pb-8 w-full max-w-md">
                {/* biome-ignore lint/performance/noImgElement: Tauri static logo, next/image optimization unavailable */}
                <img
                  src="/logo.png"
                  alt="BwBrowser"
                  className="w-16 h-16 rounded-2xl mb-4 shadow-lg"
                />

                <h1 className="text-2xl font-bold text-foreground mb-1">
                  注册成功
                </h1>

                <p className="text-xs text-muted-foreground mb-6">
                  账号已创建，
                  {registerCountdown !== null
                    ? `${registerCountdown} 秒后自动登录`
                    : "正在准备登录..."}
                </p>

                {registerInfo && (
                  <div className="w-full rounded-lg border border-border bg-muted/40 p-4 space-y-2.5 text-sm">
                    <div className="flex justify-between items-center gap-3">
                      <span className="text-muted-foreground shrink-0">
                        登录账号
                      </span>
                      <span className="font-medium break-all text-right">
                        {registerInfo.username}
                      </span>
                    </div>
                    <div className="flex justify-between items-center gap-3">
                      <span className="text-muted-foreground shrink-0">
                        登录密码
                      </span>
                      <span className="font-medium break-all text-right">
                        {registerInfo.password}
                      </span>
                    </div>
                    <div className="flex justify-between items-center gap-3">
                      <span className="text-muted-foreground shrink-0">
                        公司代码
                      </span>
                      <span className="font-medium text-primary">
                        {registerInfo.companyCode || "—"}
                      </span>
                    </div>
                  </div>
                )}

                <p className="text-xs text-muted-foreground mt-2">
                  公司代码请妥善保管，找回或加入公司时需要用到
                </p>

                <div className="w-full space-y-3 mt-6">
                  <button
                    type="button"
                    onClick={handleRegisterLoginNow}
                    disabled={isLoggingIn}
                    className="w-full h-10 bg-primary text-primary-foreground rounded-lg font-medium text-sm hover:bg-primary/90 transition-colors disabled:opacity-50 flex items-center justify-center gap-2 cursor-pointer"
                  >
                    {isLoggingIn && (
                      <LuLoader className="w-4 h-4 animate-spin" />
                    )}
                    {isLoggingIn ? "登录中..." : "立即登录"}
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      clearRegisterCountdown();
                      setRegisterInfo(null);
                      setView("login");
                    }}
                    disabled={isLoggingIn}
                    className="w-full h-10 text-sm text-muted-foreground border border-border rounded-lg hover:bg-muted hover:text-foreground transition-colors cursor-pointer disabled:opacity-50"
                  >
                    稍后再说
                  </button>
                </div>
              </div>
            ) : (
              <div className="flex flex-col items-center px-8 pt-12 pb-8 w-full max-w-md">
                {/* biome-ignore lint/performance/noImgElement: Tauri static logo, next/image optimization unavailable */}
                <img
                  src="/logo.png"
                  alt="BwBrowser"
                  className="w-16 h-16 rounded-2xl mb-4 shadow-lg"
                />

                <h1 className="text-2xl font-bold text-foreground mb-1">
                  BwBrowser
                </h1>

                <p className="text-xs text-muted-foreground mb-8">
                  云端同步 · 团队协作 · 指纹隔离
                </p>

                <div className="w-full space-y-4">
                  <div className="space-y-1.5">
                    <Label
                      htmlFor="bwbrowser-username"
                      className="text-xs text-muted-foreground"
                    >
                      用户名
                    </Label>
                    <div className="relative">
                      <LuUser className="absolute left-3 top-1/2 -translate-y-1/2 w-4 h-4 text-muted-foreground pointer-events-none" />
                      <Input
                        id="bwbrowser-username"
                        placeholder="请输入用户名"
                        value={username}
                        onChange={(e) => {
                          setUsername(e.target.value);
                          if (countdown !== null) handleCancelAutoLogin();
                        }}
                        onKeyDown={(e) => {
                          if (
                            e.key === "Enter" &&
                            username.trim() &&
                            password.trim()
                          ) {
                            void handleLogin();
                          }
                        }}
                        autoComplete="username"
                        autoFocus={!isLoggingIn && countdown === null}
                        disabled={isLoggingIn}
                        className="pl-9"
                      />
                    </div>
                  </div>

                  <div className="space-y-1.5">
                    <Label
                      htmlFor="bwbrowser-password"
                      className="text-xs text-muted-foreground"
                    >
                      密码
                    </Label>
                    <div className="relative">
                      <LuLock className="absolute left-3 top-1/2 -translate-y-1/2 w-4 h-4 text-muted-foreground pointer-events-none" />
                      <Input
                        id="bwbrowser-password"
                        type="password"
                        placeholder="请输入密码"
                        value={password}
                        onChange={(e) => {
                          setPassword(e.target.value);
                          if (countdown !== null) handleCancelAutoLogin();
                        }}
                        onKeyDown={(e) => {
                          if (
                            e.key === "Enter" &&
                            username.trim() &&
                            password.trim()
                          ) {
                            void handleLogin();
                          }
                        }}
                        autoComplete="current-password"
                        disabled={isLoggingIn}
                        className="pl-9"
                      />
                    </div>
                  </div>

                  <div className="flex items-center justify-between">
                    <div className="flex items-center space-x-2">
                      <Checkbox
                        id="bwbrowser-remember"
                        checked={remember}
                        onCheckedChange={(checked) => {
                          const val = checked === true;
                          setRemember(val);
                          if (!val) setAutoLogin(false);
                          if (countdown !== null) handleCancelAutoLogin();
                        }}
                      />
                      <Label
                        htmlFor="bwbrowser-remember"
                        className="text-xs cursor-pointer"
                      >
                        记住密码
                      </Label>
                    </div>
                    <div className="flex items-center space-x-2">
                      <Checkbox
                        id="bwbrowser-auto-login"
                        checked={autoLogin}
                        disabled={!remember}
                        onCheckedChange={(checked) => {
                          const val = checked === true;
                          setAutoLogin(val);
                          if (val && !remember) setRemember(true);
                          if (countdown !== null) handleCancelAutoLogin();
                        }}
                      />
                      <Label
                        htmlFor="bwbrowser-auto-login"
                        className={cn(
                          "text-xs cursor-pointer",
                          !remember && "text-muted-foreground opacity-60",
                        )}
                      >
                        自动登录
                      </Label>
                    </div>
                  </div>

                  <button
                    type="button"
                    onClick={() => void handleLogin()}
                    disabled={
                      isLoggingIn || !username.trim() || !password.trim()
                    }
                    className="w-full h-10 bg-primary text-primary-foreground rounded-lg font-medium text-sm hover:bg-primary/90 transition-colors disabled:opacity-50 disabled:pointer-events-none flex items-center justify-center gap-2"
                  >
                    {isLoggingIn && (
                      <LuLoader className="w-4 h-4 animate-spin" />
                    )}
                    {isLoggingIn ? "登录中..." : "登录"}
                  </button>

                  <p className="text-center text-xs text-muted-foreground">
                    没有账号？
                    <button
                      type="button"
                      onClick={() => setView("register")}
                      className="text-primary hover:underline ml-1 cursor-pointer"
                    >
                      立即注册
                    </button>
                  </p>
                </div>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
