// 部品ごとの専用の見せ方の登録。ここに無い部品は、共通の見せ方（draftParts.tsx の DraftCard）で出る。
//
// 足し方: `drafts/<名前>.tsx` に `export default function 名前({ ... }: DraftViewProps)` を書き、
// 下の自分の番号の行のすぐ下に 1 行足す（ほかの行・空行は動かさない）。例:
//   apo_handover: view(() => import("./ApoHandover")),
// 鍵は Rust の Drafter::id と同じにする。
import { lazy, type ComponentType } from "react";
import type { DraftViewProps } from "../draftParts";

type View = ComponentType<DraftViewProps>;

/** 開いたときだけ読み込む。 */
export function view(load: () => Promise<{ default: View }>): View {
  return lazy(load);
}

export const draftViews: Record<string, View> = {
  // 2-2 BPO のアポを FS に渡す

  // 2-3 前日の確認

  // 2-4 BPO の取引の実施・未実施

  // 2-5 商談の後のヨミ・次の期限・フォローの文

  // 2-6 申込書の準備
  order_prep: view(() => import("./OrderSent")),

  // 2-7 引き継ぎ

  // 2-8 担当決定の知らせ
  first_meeting: view(() => import("./FirstMeeting")),

  // 2-9 掲載の状態

  // 2-10 応募者の報告

  // 2-11 定期の報告書

  // 2-12 継続の提案

  // 2-13 再契約の先

  // 3-3 目標の案
  targets: view(() => import("./Targets")),

  // 3-5 掲載前の確認
  prepublish_check: view(() => import("./PrepublishCheck")),

  // 4-1 返った申込書
  order_returned: view(() => import("./OrderSent").then((m) => ({ default: m.OrderReturned }))),

  // 4-2 1 次チェックの照合
  first_check: view(() => import("./OrderPdf")),

  // 6-2 キャンセルの承認の記録
  cancel_approval: view(() => import("./CancelApproval")),
  cancel_flow: view(() => import("./CancelFlow")),

  // 4-3 会計ソフトのファイル

  // 4-4 請求書・入金・未入金
  payments: view(() => import("./PaymentMarks")),

  // 5-2 架電の順

  // 5-3 商談の下調べ
  meeting_prep: view(() => import("./IndeedImport")),

  // 5-4 1on1 の材料
  one_on_one: view(() => import("./OneOnOne")),

  // 5-5 応募数の見込み

  // 5-6 リストの受け取り

  // 5-7 応募者への連絡

  // 6-5 受注の抜け
  order_reply_check: view(() => import("./OrderSent")),

  // 6-6 通しの試験の切れ目
  meeting_confirm: view(() => import("./MeetingConfirm")),
};

/** 押す所を、下書きの上にも出す部品（下まで送らずに押せるように）。 */
export const draftTops: Record<string, View> = {
  prepublish_check: view(() =>
    import("./PrepublishCheck").then((m) => ({ default: m.PrepublishTop })),
  ),
  meeting_confirm: view(() =>
    import("./MeetingConfirm").then((m) => ({ default: m.ConfirmRecord })),
  ),
};
