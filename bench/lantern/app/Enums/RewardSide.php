<?php

namespace App\Enums;

/** Who a reward is for: the member who invited, or the one who joined. */
enum RewardSide: string
{
    case Host = 'host';
    case Newcomer = 'newcomer';
}
