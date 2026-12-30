import { useState } from 'react';
import { BarChart3 } from 'lucide-react';
import { Card } from '@/components/ui/card';
import {
  Empty,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from '@/components/ui/empty';
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group';
import { formatPctFromFraction, formatUsd } from '@/lib/format';
import type { AttributionRow } from '@/types/domain';

interface AttributionViewProps {
  rows: AttributionRow[];
}

type BucketFilter = 'all' | 'pair' | 'session';

export function AttributionView({ rows }: AttributionViewProps) {
  const [bucket, setBucket] = useState<BucketFilter>('all');
  const filtered = bucket === 'all' ? rows : rows.filter((r) => r.bucket === bucket);

  function handleBucketChange(values: string[]) {
    const next = values[0];
    if (next === 'all' || next === 'pair' || next === 'session') {
      setBucket(next);
    }
  }

  return (
    <div className="flex flex-col gap-5">
      <header className="flex flex-wrap items-center justify-between gap-3">
        <h1
          id="main-heading"
          tabIndex={-1}
          className="text-xl font-semibold tracking-tight text-foreground sm:text-2xl"
        >
          Attribution
        </h1>

        <ToggleGroup
          value={[bucket]}
          onValueChange={handleBucketChange}
          spacing={0}
          variant="outline"
          aria-label="Filter attribution bucket"
        >
          <ToggleGroupItem value="all">All</ToggleGroupItem>
          <ToggleGroupItem value="pair">By pair</ToggleGroupItem>
          <ToggleGroupItem value="session">By session</ToggleGroupItem>
        </ToggleGroup>
      </header>

      {filtered.length === 0 ? (
        <Card className="p-0">
          <Empty className="py-12">
            <EmptyHeader>
              <EmptyMedia variant="icon">
                <BarChart3 aria-hidden="true" />
              </EmptyMedia>
              <EmptyTitle>No closed trades yet</EmptyTitle>
            </EmptyHeader>
          </Empty>
        </Card>
      ) : (
        <Card className="p-0">
          <div
            tabIndex={0}
            role="region"
            aria-labelledby="attribution-caption"
            className="pg-table-wrapper"
          >
            <table className="pg-table">
              <caption id="attribution-caption" className="visually-hidden">
                Attribution by pair and session
              </caption>
              <thead>
                <tr>
                  <th scope="col">Group</th>
                  <th scope="col">Trades</th>
                  <th scope="col">Win rate</th>
                  <th scope="col">PF</th>
                  <th scope="col">Avg R</th>
                  <th scope="col">Net PnL</th>
                </tr>
              </thead>
              <tbody>
                {filtered.map((row) => {
                  const pnlNeg = row.netPnlUsd.trim().startsWith('-');
                  return (
                    <tr key={row.id}>
                      <th scope="row">{row.group}</th>
                      <td data-label="Trades" className="font-num">
                        {row.trades}
                      </td>
                      <td data-label="Win rate" className="font-num">
                        {formatPctFromFraction(row.winRatePct, 1)}
                      </td>
                      <td data-label="PF" className="font-num">
                        {row.profitFactor}
                      </td>
                      <td data-label="Avg R" className="font-num">
                        {row.expectancyR.startsWith('-') ? `${row.expectancyR}R` : `+${row.expectancyR}R`}
                      </td>
                      <td
                        data-label="Net PnL"
                        className={
                          pnlNeg
                            ? 'font-num font-semibold text-destructive'
                            : 'font-num font-semibold text-safe'
                        }
                      >
                        {formatUsd(row.netPnlUsd, true)}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </Card>
      )}
    </div>
  );
}
