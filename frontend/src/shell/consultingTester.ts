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
