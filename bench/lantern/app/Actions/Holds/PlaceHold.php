<?php

namespace App\Actions\Holds;

use App\Enums\QueueStage;
use App\Models\Hold;
use App\Models\User;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Str;

class PlaceHold
{
    /** @return array{0: Hold, 1: string} The hold and the code that collects it. */
    public function handle(User $member, int $itemId, ?string $note = null): array
    {
        $code = Str::random(6);

        $hold = DB::transaction(function () use ($member, $itemId, $note, $code) {
            return Hold::query()->create([
                'reference' => 'H'.Str::upper(Str::random(8)),
                'user_id' => $member->id,
                'item_id' => $itemId,
                'note' => $note,
                'code_hash' => hash('sha256', $code),
                'status' => QueueStage::Waiting,
                'expires_at' => now()->addDays(3),
            ]);
        });

        return [$hold, $code];
    }
}
