import { useState } from 'react';
import { FileDown, ShieldAlert } from 'lucide-react';
import { Alert, AlertAction, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import {
  Card,
  CardAction,
  CardContent,
  CardHeader,
  CardTitle,
} from '@/components/ui/card';
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group';
import { BrokerBadge, SemanticBadge } from '@/components/StatusBadge';
import type { LiveAuditEventDto, ServerHealthSnapshot } from '@/lib/api';
import type { AccountSummary, DailyBriefMeta } from '@/types/domain';

interface OpsBridgeViewProps {
  account: AccountSummary | null;
  meta: DailyBriefMeta;
  serverHealth: ServerHealthSnapshot | null;
  auditEvents: LiveAuditEventDto[];
  killSwitchActive: boolean;
  onClearKillSwitch: () => void;
  onConfirmNewsClear: () => void;
  onExportBrief: () => void;
}

type AuditFilter = 'all' | 'failures';

export function OpsBridgeView({
  account,
  meta,
  serverHealth,
  auditEvents,
  killSwitchActive,
  onClearKillSwitch,
  onConfirmNewsClear,
  onExportBrief,
}: OpsBridgeViewProps) {
  const [auditFilter, setAuditFilter] = useState<AuditFilter>('all');
  const bridgeConnected = serverHealth?.bridgeStatus === 'connected';
  const isOffline = serverHealth === null;
  const newsAllowed = account?.newsBlackoutEnabled === false;

  const isFailureEvent = (eventType: string) =>
    eventType.endsWith('_failed') ||
    eventType === 'order_rejected' ||
    eventType === 'bridge_disconnected';

  const visibleAuditEvents =
    auditFilter === 'failures'
      ? auditEvents.filter((ev) => isFailureEvent(ev.event_type))
      : auditEvents;

  function handleAuditFilter(values: string[]) {
    const next = values[0];
    if (next === 'all' || next === 'failures') {
      setAuditFilter(next);
    }
  }

  return (
    <div className="flex flex-col gap-5">
      <h1
        id="main-heading"
        tabIndex={-1}
        className="text-xl font-semibold tracking-tight text-foreground sm:text-2xl"
      >
        Ops
      </h1>

      <section
        aria-label="Runtime health"
        className="grid gap-px overflow-hidden rounded-lg border bg-border md:grid-cols-3"
      >
        <div className="flex flex-col gap-2 bg-card p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs text-muted-foreground">Bridge</span>
            {account && (
              <BrokerBadge
                brokerKind={account.brokerKind}
                bridgeConnected={bridgeConnected}
                isPreview={isOffline}
                executionMode={account.executionMode}
              />
            )}
          </div>
          <div
            className={
              bridgeConnected
                ? 'text-lg font-semibold text-safe'
                : isOffline
                  ? 'text-lg font-semibold text-muted-foreground'
                  : 'text-lg font-semibold text-destructive'
            }
          >
            {isOffline ? 'Offline' : bridgeConnected ? 'Connected' : 'Disconnected'}
          </div>
        </div>

        <div className="flex flex-col gap-2 bg-card p-4">
          <span className="text-xs text-muted-foreground">News</span>
          <div
            className={
              newsAllowed || serverHealth?.newsStatus === 'fresh'
                ? 'text-lg font-semibold text-safe'
                : 'text-lg font-semibold text-caution'
            }
          >
            {newsAllowed
              ? 'Allowed'
              : serverHealth
                ? serverHealth.newsStatus === 'fresh'
                  ? 'Fresh'
                  : serverHealth.newsStatus === 'stale'
                    ? 'Stale'
                    : 'Unavailable'
                : 'Offline'}
          </div>
          {!newsAllowed && serverHealth && serverHealth.newsStatus !== 'fresh' && (
            <Button variant="outline" size="xs" className="w-fit" onClick={onConfirmNewsClear}>
              Mark clear (24h)
            </Button>
          )}
        </div>

        <div className="flex flex-col gap-2 bg-card p-4">
          <span className="text-xs text-muted-foreground">Database</span>
          <div
            className={
              serverHealth
                ? 'text-lg font-semibold text-safe'
                : 'text-lg font-semibold text-muted-foreground'
            }
          >
            {serverHealth ? serverHealth.dbMode : 'Offline'}
          </div>
        </div>
      </section>

      {killSwitchActive && (
        <Alert
          variant="destructive"
          className="border-destructive-border bg-destructive-surface"
        >
          <ShieldAlert aria-hidden="true" />
          <AlertTitle>Kill switch active</AlertTitle>
          <AlertDescription>New entries halted. Stop-Losses stay active.</AlertDescription>
          <AlertAction>
            <Button variant="outline" size="sm" onClick={onClearKillSwitch}>
              Clear
            </Button>
          </AlertAction>
        </Alert>
      )}

      <Card>
        <CardHeader>
          <CardTitle>Daily brief</CardTitle>
          <CardAction>
            <Button
              variant={isOffline ? 'outline' : 'default'}
              onClick={onExportBrief}
              disabled={isOffline}
            >
              <FileDown data-icon="inline-start" aria-hidden="true" />
              Export
            </Button>
          </CardAction>
        </CardHeader>
        <CardContent>
          {meta.snapshotFiles.length === 0 ? (
            <p className="text-xs text-muted-foreground">No snapshots exported yet.</p>
          ) : (
            <ul className="flex flex-col divide-y rounded-lg border">
              {meta.snapshotFiles.map((file) => (
                <li
                  key={file}
                  className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-xs"
                >
                  <span className="font-num text-foreground">{file}</span>
                  <SemanticBadge tone="safe">Read-only</SemanticBadge>
                </li>
              ))}
            </ul>
          )}
        </CardContent>
      </Card>

      {serverHealth && (
        <Card>
          <CardHeader>
            <CardTitle>Audit log</CardTitle>
            <CardAction>
              <ToggleGroup
                value={[auditFilter]}
                onValueChange={handleAuditFilter}
                spacing={0}
                variant="outline"
                size="sm"
                aria-label="Filter audit events"
              >
                <ToggleGroupItem value="all">All ({auditEvents.length})</ToggleGroupItem>
                <ToggleGroupItem value="failures">
                  Failures ({auditEvents.filter((e) => isFailureEvent(e.event_type)).length})
                </ToggleGroupItem>
              </ToggleGroup>
            </CardAction>
          </CardHeader>
          <CardContent>
            {visibleAuditEvents.length === 0 ? (
              <p className="py-3 text-center text-xs text-muted-foreground">No events.</p>
            ) : (
              <ul className="flex flex-col divide-y">
                {visibleAuditEvents.map((ev) => {
                  const isFailure = isFailureEvent(ev.event_type);
                  return (
                    <li
                      key={ev.id}
                      className={
                        isFailure
                          ? 'flex flex-wrap items-center justify-between gap-2 rounded-md bg-destructive-surface px-3 py-2 text-xs'
                          : 'flex flex-wrap items-center justify-between gap-2 py-2 text-xs'
                      }
                    >
                      <div className="flex flex-wrap items-baseline gap-2">
                        <span
                          className={
                            isFailure
                              ? 'font-num font-semibold text-destructive'
                              : 'font-num font-medium text-foreground'
                          }
                        >
                          {ev.event_type}
                        </span>
                        <span className="text-muted-foreground">{ev.detail}</span>
                      </div>
                      <span className="font-num text-[11px] text-muted-foreground">
                        {ev.created_at_utc.slice(0, 19)}Z
                      </span>
                    </li>
                  );
                })}
              </ul>
            )}
          </CardContent>
        </Card>
      )}
    </div>
  );
}
