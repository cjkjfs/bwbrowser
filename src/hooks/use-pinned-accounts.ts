"use client";

import { useSyncExternalStore } from "react";

/** 置顶账号 ID 的共享存储：顶部快捷入口与云端账号列表共用同一份状态。 */
const pinnedKey = (companyId: number | null | undefined) =>
  `bwbrowser_pinned_accounts:${companyId ?? "default"}`;

const keyOf = (companyId: number | null | undefined) =>
  companyId == null ? "default" : String(companyId);

const EMPTY: number[] = [];
const cache = new Map<string, number[]>();
const listeners = new Set<() => void>();

const readFromStorage = (companyId: number | null | undefined): number[] => {
  if (typeof window === "undefined") return EMPTY;
  try {
    const raw = localStorage.getItem(pinnedKey(companyId));
    const arr = raw ? JSON.parse(raw) : [];
    return Array.isArray(arr)
      ? arr.filter((n) => Number.isFinite(n)).map(Number)
      : EMPTY;
  } catch {
    return EMPTY;
  }
};

export const getPinnedIds = (
  companyId: number | null | undefined,
): number[] => {
  const k = keyOf(companyId);
  let ids = cache.get(k);
  if (!ids) {
    ids = readFromStorage(companyId);
    cache.set(k, ids);
  }
  return ids;
};

export const subscribePinned = (listener: () => void): (() => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};

const emit = () => {
  for (const listener of listeners) listener();
};

export const setPinnedIds = (
  companyId: number | null | undefined,
  ids: number[],
): void => {
  cache.set(keyOf(companyId), ids);
  try {
    localStorage.setItem(pinnedKey(companyId), JSON.stringify(ids));
  } catch {
    /* ignore */
  }
  emit();
};

export const togglePinnedAccount = (
  companyId: number | null | undefined,
  accountId: number,
): number[] => {
  const cur = getPinnedIds(companyId);
  if (cur.includes(accountId)) {
    const next = cur.filter((x) => x !== accountId);
    setPinnedIds(companyId, next);
    return next;
  }
  const next = [...cur, accountId];
  setPinnedIds(companyId, next);
  return next;
};

export const usePinnedAccountIds = (
  companyId: number | null | undefined,
): number[] =>
  useSyncExternalStore(
    subscribePinned,
    () => getPinnedIds(companyId),
    () => EMPTY,
  );
