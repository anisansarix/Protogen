import { Monitor, Moon, Sun } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group';
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip';
import { useTheme, type ThemePreference } from '@/lib/theme-context';

export function ThemeQuickToggle() {
  const { resolvedTheme, toggleTheme } = useTheme();
  const nextLabel =
    resolvedTheme === 'dark' ? 'Switch to light theme' : 'Switch to dark theme';

  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <Button
            variant="ghost"
            size="icon"
            onClick={toggleTheme}
            aria-label={nextLabel}
          />
        }
      >
        {resolvedTheme === 'dark' ? <Sun /> : <Moon />}
      </TooltipTrigger>
      <TooltipContent>{nextLabel}</TooltipContent>
    </Tooltip>
  );
}

export function ThemeSegmentedControl() {
  const { preference, systemTheme, setTheme } = useTheme();

  function handleChange(values: string[]) {
    const next = values[0];
    if (next === 'system' || next === 'light' || next === 'dark') {
      setTheme(next as ThemePreference);
    }
  }

  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex items-center justify-between text-[11px] text-sidebar-foreground/70">
        <span>Appearance</span>
        {preference === 'system' && (
          <span className="capitalize">System ({systemTheme})</span>
        )}
      </div>
      <ToggleGroup
        value={[preference]}
        onValueChange={handleChange}
        spacing={0}
        variant="outline"
        size="sm"
        className="w-full"
        aria-label="Color theme preference"
      >
        <ToggleGroupItem value="light" className="flex-1" aria-label="Light theme">
          <Sun />
          <span>Light</span>
        </ToggleGroupItem>
        <ToggleGroupItem value="dark" className="flex-1" aria-label="Dark theme">
          <Moon />
          <span>Dark</span>
        </ToggleGroupItem>
        <ToggleGroupItem value="system" className="flex-1" aria-label="System theme">
          <Monitor />
          <span>Auto</span>
        </ToggleGroupItem>
      </ToggleGroup>
    </div>
  );
}
