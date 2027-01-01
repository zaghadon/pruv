<?php

namespace App\Services\Rewards;

use App\Enums\RewardSide;
use App\Models\Reward;

class RewardDesk
{
    public function points(Reward $reward): int
    {
        return $reward->role === RewardSide::Newcomer ? 5 : 10;
    }
}
