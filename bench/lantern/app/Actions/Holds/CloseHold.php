<?php

namespace App\Actions\Holds;

use App\Enums\QueueStage;
use App\Models\Hold;
use Illuminate\Support\Facades\DB;

class CloseHold
{
    /** End a hold that was not collected, on expiry or when the member withdraws it. */
    public function handle(Hold $hold, QueueStage $as = QueueStage::Lapsed): bool
    {
        return DB::transaction(function () use ($hold, $as) {
            $locked = Hold::query()->whereKey($hold->id)->lockForUpdate()->firstOrFail();

            if ($locked->status !== QueueStage::Waiting) {
                return false;
            }

            $locked->update(['status' => $as]);

            return true;
        });
    }
}
