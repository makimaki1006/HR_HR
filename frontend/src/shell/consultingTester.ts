import { createContext, useContext } from 'react';

/**
 * コンサル側の自動化を見せてよいテスターか。AppShell が /api/nav の consulting_tester を入れる。
 * 読み込み中・読めなかったとき・AppShell の外では false (見せない)。
 */
export const ConsultingTesterContext = createContext(false);

/** テスターだけに見せる欄で `if (!useConsultingTester()) return null;` と使う。サーバー側でも必ず断る。 */
export function useConsultingTester(): boolean {
  return useContext(ConsultingTesterContext);
}

/**
 * 管理者か。AppShell が /api/nav の is_admin を入れる。
 * テスターの一覧にいない管理者にも見せる画面（週 1 の案件の見直し）で使う。サーバー側でも必ず断る。
 */
export const NavAdminContext = createContext(false);

/** 管理者だけに見せる欄で `if (!useNavAdmin()) return null;` と使う。 */
export function useNavAdmin(): boolean {
  return useContext(NavAdminContext);
}
