import { Button } from "@/components/ui/Button";
import { EmptyDropHero } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import { NAV_GROUPS, type PageId } from "@/types/app";
import { defaultTo } from "es-toolkit/compat";

export function PlannedPage({ pageId }: { pageId: PageId }) {
  const { setActivePage } = useApp();
  const meta = NAV_GROUPS.flatMap((group) => group.items).find((item) => item.id === pageId);

  return (
    <EmptyDropHero
      title={`${defaultTo(meta?.label, pageId)} · 迁移中`}
      description={
        meta?.cliHint
          ? `底层引擎已就绪：${meta.cliHint}`
          : "当前页面功能正在接入，可先前往压缩台或刻录光盘"
      }
      actions={
        <>
          <Button variant="primary" size="md" onClick={() => setActivePage("compress")}>
            前往压缩台
          </Button>
          <Button variant="outline" size="md" onClick={() => setActivePage("burn")}>
            前往刻录光盘
          </Button>
        </>
      }
    />
  );
}
