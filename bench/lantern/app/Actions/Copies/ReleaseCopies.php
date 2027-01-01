<?php

namespace App\Actions\Copies;

use App\Enums\PrintStage;
use App\Models\CopyJob;
use App\Models\DeskLog;

class ReleaseCopies
{
    /** The member is at the printer. A job that is no longer queued stays as it is. */
    public function handle(CopyJob $job, ?string $printer = null): void
    {
        if ($job->status !== PrintStage::Queued) {
            return;
        }

        $job->update(['status' => PrintStage::Released, 'printer' => $printer]);
        DeskLog::query()->create(['action' => "released job {$job->id}"]);
    }
}
