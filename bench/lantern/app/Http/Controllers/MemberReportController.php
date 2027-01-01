<?php

namespace App\Http\Controllers;

use App\Models\Hold;

class MemberReportController extends Controller
{
    public function __invoke(Hold $hold)
    {
        return ['member' => $hold->user_id, 'status' => $hold->status];
    }
}
