<?php

namespace App\Actions\Copies;

use App\Enums\PaperSize;
use App\Enums\PrintStage;
use App\Models\CopyJob;
use App\Models\User;

class QueueCopies
{
    public function handle(User $owner, int $pages, PaperSize $paper): CopyJob
    {
        return CopyJob::query()->create([
            'user_id' => $owner->id,
            'pages' => $pages,
            'paper' => $paper,
            'status' => PrintStage::Queued,
        ]);
    }
}
